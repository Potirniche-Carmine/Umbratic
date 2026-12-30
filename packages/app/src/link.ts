/**
 * How the interface and the engine know each other. `crates/umbratic-engine/src/link.rs` is the other end; `protocol.ts`
 * describes the exchange.
 *
 * The host hands the interface the 256-bit key of this launch of the engine; the key itself never crosses the socket.
 * Each side opens with 32 random bytes and proves that it holds the key by what HKDF-SHA256 makes of the key and both.
 * After that the frames are plain JSON: the socket never leaves this computer (a server's comes through its SSH), and
 * the native apps have no fast way to open a sealed frame, which held up every press while a chat was read.
 */
import {hkdf} from '@noble/hashes/hkdf';
import {hmac} from '@noble/hashes/hmac';
import {sha256} from '@noble/hashes/sha2';

const VERSION = 2;
const HEX_BYTE: string[] = Array.from({length: 256}, (_, value) => value.toString(16).padStart(2, '0'));
const UNHEX = new Int8Array(128).fill(-1);
for (let i = 0; i < 10; i++) UNHEX[48 + i] = i;
for (let i = 0; i < 6; i++) UNHEX[97 + i] = 10 + i;

const textEncoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;
function hex(bytes: Uint8Array): string {
  const len = bytes.length;
  if (!len) return '';
  const chunks: string[] = [];
  let index = 0;
  for (; index + 7 < len; index += 8) {
    chunks.push(
      HEX_BYTE[bytes[index]] + HEX_BYTE[bytes[index + 1]] + HEX_BYTE[bytes[index + 2]] + HEX_BYTE[bytes[index + 3]]
      + HEX_BYTE[bytes[index + 4]] + HEX_BYTE[bytes[index + 5]] + HEX_BYTE[bytes[index + 6]] + HEX_BYTE[bytes[index + 7]],
    );
  }
  if (index < len) {
    let tail = '';
    for (; index < len; index++) tail += HEX_BYTE[bytes[index]];
    chunks.push(tail);
  }
  return chunks.length === 1 ? chunks[0] : chunks.join('');
}

function unhex(text: string): Uint8Array | null {
  const len = text.length;
  if (len & 1) return null;
  const bytes = new Uint8Array(len >>> 1);
  for (let i = 0, j = 0; i < len; i += 2, j++) {
    const c1 = text.charCodeAt(i);
    const c2 = text.charCodeAt(i + 1);
    if ((c1 | c2) >= 128) return null;
    const hi = UNHEX[c1];
    const lo = UNHEX[c2];
    if ((hi | lo) < 0) return null;
    bytes[j] = (hi << 4) | lo;
  }
  return bytes;
}

/** The bytes of text that is all ASCII. */
function bytesOf(text: string): Uint8Array {
  if (textEncoder) return textEncoder.encode(text);
  const bytes = new Uint8Array(text.length);
  for (let index = 0; index < text.length; index++) bytes[index] = text.charCodeAt(index);
  return bytes;
}

const LONE_SURROGATE = /[\ud800-\udbff][\udc00-\udfff]|[\ud800-\udfff]/g;

/** A request as JSON. Half of a character pair on its own, which the engine cannot read, becomes the replacement character. */
export function written(value: unknown): string {
  const json = JSON.stringify(value);
  if (json.indexOf('\\ud') < 0) return json;
  const whole = (text: string) => text.replace(LONE_SURROGATE, found => (found.length === 2 ? found : '\ufffd'));
  return JSON.stringify(value, (_name, part: unknown) => (typeof part === 'string' ? whole(part) : part));
}

/** Whether two proofs are the same, in a time that does not say where they differ. */
function same(a: Uint8Array, b: Uint8Array | null): boolean {
  if (!b || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

let openings = 0;

/**
 * 32 bytes no earlier connection under this key used. The system's random numbers where the host has them (a
 * browser); otherwise the key itself turns the time and a count into bytes nobody without it can predict.
 */
function fresh(key: Uint8Array): Uint8Array {
  const system = (globalThis as {crypto?: {getRandomValues?(bytes: Uint8Array): Uint8Array}}).crypto;
  if (system?.getRandomValues) return system.getRandomValues(new Uint8Array(32));
  return hmac(sha256, key, bytesOf(`umbratic opening ${Date.now()} ${openings++} ${Math.random()}`));
}

export type LinkOptions = {
  /** Restrict server-pushed events on this connection to the named event types (e.g. `['environments']`). */
  events?: readonly string[];
};

export type Link = {
  /** The first frame to send when the socket opens. */
  opening: string;
  /** Separate HKDF-derived token for `/media` image requests (never the launch key). */
  readonly mediaToken: string;
  /** Takes the engine's first frame and gives the one that answers it, after which requests may follow. Null when the
   * engine did not prove that it holds the key: the socket is then of no use. */
  begin(reply: string): string | null;
};

/** One connection's opening. `key` is the 64 hex digits the host got from the engine. */
export function link(key: string, options?: LinkOptions): Link {
  const secret = unhex(key);
  if (!secret || secret.length !== 32) throw new Error('The engine gave no key.');
  const salt = fresh(secret);
  return {
    opening: JSON.stringify({umbratic: VERSION, salt: hex(salt), ...(options?.events ? {events: options.events} : null)}),
    mediaToken: hex(hkdf(sha256, secret, undefined, bytesOf('umbratic media'), 32)),
    begin(reply) {
      let answer: {umbratic?: unknown; salt?: unknown; proof?: unknown};
      try { answer = JSON.parse(reply); } catch { return null; }
      if (answer?.umbratic !== VERSION || typeof answer.salt !== 'string' || typeof answer.proof !== 'string') return null;
      const theirs = unhex(answer.salt);
      if (!theirs || theirs.length !== 32) return null;
      const both = new Uint8Array(64);
      both.set(salt);
      both.set(theirs, 32);
      if (!same(hkdf(sha256, secret, both, bytesOf('umbratic engine'), 32), unhex(answer.proof))) return null;
      return JSON.stringify({proof: hex(hkdf(sha256, secret, both, bytesOf('umbratic interface'), 32))});
    },
  };
}
