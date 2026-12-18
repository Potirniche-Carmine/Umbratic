import test from 'node:test';
import assert from 'node:assert/strict';
import {Assembler, CHUNK, chunksOf, MAX_FROM_COMPUTER, MAX_FROM_PHONE} from '../../packages/app/src/remote/chunks.ts';

test('a message goes in chunks of at most 49152 bytes, the last one flagged', () => {
  for (const size of [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 5]) {
    const message = Uint8Array.from({length: size}, (_, i) => i % 251);
    const chunks = chunksOf(message);
    assert.equal(chunks.length, Math.max(1, Math.ceil(size / CHUNK)));
    chunks.forEach((chunk, index) => {
      assert.equal(chunk[0], index === chunks.length - 1 ? 1 : 0);
      assert.ok(chunk.length <= 1 + CHUNK);
    });
    const assembler = new Assembler();
    let whole = null;
    chunks.forEach((chunk, index) => {
      whole = assembler.take(chunk);
      assert.equal(whole === null, index < chunks.length - 1);
    });
    assert.deepEqual(whole, message);
  }
  assert.equal(MAX_FROM_PHONE, 24 * 1024 * 1024);
  assert.equal(MAX_FROM_COMPUTER, 32 * 1024 * 1024);
});

test('chunks that break the rules are refused', () => {
  assert.throws(() => new Assembler().take(new Uint8Array(0)));
  assert.throws(() => new Assembler().take(Uint8Array.of(2, 1)));
  assert.throws(() => new Assembler().take(new Uint8Array(CHUNK + 2)));
  const small = new Assembler(CHUNK);
  small.take(new Uint8Array(CHUNK + 1));
  assert.throws(() => small.take(Uint8Array.of(1, 1)));
  assert.throws(() => chunksOf(new Uint8Array(11), 10));
  // One message after another, kept apart.
  const assembler = new Assembler();
  assert.deepEqual(assembler.take(Uint8Array.of(1, 7)), Uint8Array.of(7));
  assert.deepEqual(assembler.take(Uint8Array.of(1, 8)), Uint8Array.of(8));
});
