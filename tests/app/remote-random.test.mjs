import test from 'node:test';
import assert from 'node:assert/strict';
import {randomBytes, setRandomSource} from '../../packages/app/src/remote/random.ts';
import {installRandom} from '../../packages/app/src/remote/systemRandom.ts';
import {toBase64url} from '../../packages/app/src/remote/bytes.ts';

test('a host module fills random bytes from its base64url, and a short answer throws', () => {
  const asked = [];
  assert.equal(installRandom({bytes: count => (asked.push(count), toBase64url(Uint8Array.from({length: count}, (_, i) => i + 1)))}), null);
  assert.deepEqual([...randomBytes(5)], [1, 2, 3, 4, 5]);
  assert.deepEqual(asked, [5]);
  installRandom({bytes: () => null});
  assert.throws(() => randomBytes(32), /no secure random numbers/);
  installRandom({bytes: count => toBase64url(new Uint8Array(count - 1))});
  assert.throws(() => randomBytes(32), /no secure random numbers/);
  setRandomSource(null);
});

test('without a module the system crypto serves, and without either pairing is refused', () => {
  setRandomSource(null);
  assert.equal(installRandom(undefined), null);
  assert.equal(randomBytes(16).length, 16);
  const saved = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
  Object.defineProperty(globalThis, 'crypto', {value: undefined, configurable: true});
  try {
    assert.equal(installRandom(undefined), 'This build of Umbratic has no secure random numbers.');
  } finally {
    Object.defineProperty(globalThis, 'crypto', saved);
  }
});
