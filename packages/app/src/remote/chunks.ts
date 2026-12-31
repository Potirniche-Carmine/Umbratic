/**
 * Messages in sealed chunks (`docs/remote.md`, Chunks): each chunk opens to one flag byte, `0` more follows or `1`
 * the last, then up to 49152 bytes of the message. Chunks of one message are never mixed with another's.
 */
export const CHUNK = 49152;
/** The longest message a phone sends, and the longest it takes from the computer. */
export const MAX_FROM_PHONE = 24 * 1024 * 1024;
export const MAX_FROM_COMPUTER = 32 * 1024 * 1024;

/** The plaintext chunks of one message, in order. An empty message is one empty last chunk. */
export function chunksOf(message: Uint8Array, max = MAX_FROM_PHONE): Uint8Array[] {
  if (message.length > max) throw new Error('The message is too long.');
  const out: Uint8Array[] = [];
  let at = 0;
  do {
    const end = Math.min(at + CHUNK, message.length);
    const chunk = new Uint8Array(1 + end - at);
    chunk[0] = end === message.length ? 1 : 0;
    chunk.set(message.subarray(at, end), 1);
    out.push(chunk);
    at = end;
  } while (at < message.length);
  return out;
}

/** Puts opened chunks back together. `take` gives the whole message with the last chunk, and throws on anything
 * that breaks the rules: the session then ends. */
export class Assembler {
  private parts: Uint8Array[] = [];
  private size = 0;

  constructor(private max = MAX_FROM_COMPUTER) {}

  take(chunk: Uint8Array): Uint8Array | null {
    if (chunk.length < 1 || chunk.length > 1 + CHUNK) throw new Error('A chunk has the wrong length.');
    const flag = chunk[0];
    if (flag !== 0 && flag !== 1) throw new Error('A chunk has a wrong flag.');
    this.size += chunk.length - 1;
    if (this.size > this.max) throw new Error('The message is too long.');
    this.parts.push(chunk.subarray(1));
    if (flag === 0) return null;
    const out = new Uint8Array(this.size);
    let at = 0;
    for (const part of this.parts) {
      out.set(part, at);
      at += part.length;
    }
    this.parts = [];
    this.size = 0;
    return out;
  }
}
