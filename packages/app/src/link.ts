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
const textEncoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;

function hex(bytes: Uint8Array): string {
  return Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
}

function unhex(text: string): Uint8Array | null {
  if (text.length & 1 || !/^[0-9a-f]*$/.test(text)) return null;
  const bytes = new Uint8Array(text.length >>> 1);
  for (let i = 0; i < bytes.length; i++) bytes[i] = Number.parseInt(text.slice(i * 2, i * 2 + 2), 16);
  return bytes;
}

/** The bytes of text that is all ASCII. */
function bytesOf(text: string): Uint8Array {
  if (textEncoder) return textEncoder.encode(text);
  const bytes = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i);
  return bytes;
}

const LONE_SURROGATE = /[\ud800-\udbff][\udc00-\udfff]|[\ud800-\udfff]/g;

/** A request as JSON. Half of a character pair on its own, which the engine cannot read, becomes the replacement character. */
export function written(value: unknown): string {
  const json = JSON.stringify(value);
  if (!json.includes('\\ud')) return json;
  const whole = (text: string) => text.replace(LONE_SURROGATE, found => (found.length === 2 ? found : '\ufffd'));
  return JSON.stringify(value, (_name, part: unknown) => (typeof part === 'string' ? whole(part) : part));
}

function same(a: Uint8Array, b: Uint8Array | null): boolean {
  if (!b || a.length !== b.length) return false;
  let diff = 0;
  for (const [i, byte] of a.entries()) diff |= byte ^ (b[i] ?? 0);
  return diff === 0;
}

let openings = 0;
function fresh(key: Uint8Array): Uint8Array {
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    return crypto.getRandomValues(new Uint8Array(32));
  }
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

export function link(key: string, options?: LinkOptions): Link {
  const secret = unhex(key);
  if (secret?.length !== 32) throw new Error('The engine gave no key.');
  const salt = fresh(secret);
  return {
    opening: JSON.stringify({umbratic: VERSION, salt: hex(salt), ...(options?.events ? {events: options.events} : null)}),
    mediaToken: hex(hkdf(sha256, secret, undefined, bytesOf('umbratic media'), 32)),
    begin(reply) {
      let parsed: unknown;
      try { parsed = JSON.parse(reply); } catch { return null; }
      if (!parsed || typeof parsed !== 'object') return null;
      const version: unknown = Reflect.get(parsed, 'umbratic');
      const theirSalt: unknown = Reflect.get(parsed, 'salt');
      const proof: unknown = Reflect.get(parsed, 'proof');
      if (version !== VERSION || typeof theirSalt !== 'string' || typeof proof !== 'string') return null;
      const theirs = unhex(theirSalt);
      if (theirs?.length !== 32) return null;
      const both = new Uint8Array(64);
      both.set(salt);
      both.set(theirs, 32);
      if (!same(hkdf(sha256, secret, both, bytesOf('umbratic engine'), 32), unhex(proof))) return null;
      return JSON.stringify({proof: hex(hkdf(sha256, secret, both, bytesOf('umbratic interface'), 32))});
    },
  };
}
