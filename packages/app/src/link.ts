/**
 * The seal on everything the interface and the engine say to each other. `crates/umbratic-engine/src/link.rs` is the
 * other end; `protocol.ts` describes the exchange.
 *
 * The host hands the interface the 256-bit key of this launch of the engine; the key itself never crosses the socket.
 * Each side opens with 32 random bytes, both keys of a connection come from the launch's key and those bytes
 * (HKDF-SHA256), and every later frame is AES-256-GCM under a counter.
 */
import {gcm} from '@noble/ciphers/aes';
import {hkdf} from '@noble/hashes/hkdf';
import {hmac} from '@noble/hashes/hmac';
import {sha256} from '@noble/hashes/sha2';

const VERSION = 1;
const DIGITS = '0123456789abcdef';

function hex(bytes: Uint8Array): string {
  let text = '';
  for (let index = 0; index < bytes.length; index++) text += DIGITS[bytes[index] >> 4] + DIGITS[bytes[index] & 15];
  return text;
}

function unhex(text: string): Uint8Array | null {
  if (text.length % 2 || /[^0-9a-f]/.test(text)) return null;
  const bytes = new Uint8Array(text.length / 2);
  for (let index = 0; index < bytes.length; index++) bytes[index] = parseInt(text.substr(index * 2, 2), 16);
  return bytes;
}

/** The bytes of text that is all ASCII. */
function bytesOf(text: string): Uint8Array {
  const bytes = new Uint8Array(text.length);
  for (let index = 0; index < text.length; index++) bytes[index] = text.charCodeAt(index);
  return bytes;
}

function textOf(bytes: Uint8Array): string {
  let text = '';
  for (let start = 0; start < bytes.length; start += 8192) text += String.fromCharCode.apply(null, bytes.subarray(start, start + 8192) as unknown as number[]);
  return text;
}

/**
 * JSON in ASCII alone, so neither end needs a UTF-8 coder: every other character is written as `\uXXXX`. Half of a
 * character pair on its own, which JSON cannot carry, becomes the replacement character.
 */
function plain(value: unknown): string {
  const whole = (text: string) => text.replace(/[\ud800-\udbff][\udc00-\udfff]|[\ud800-\udfff]/g, found => (found.length === 2 ? found : '�'));
  const json = JSON.stringify(value, (_name, part: unknown) => (typeof part === 'string' ? whole(part) : part));
  return json.replace(/[\u0080-￿]/g, character => '\\u' + character.charCodeAt(0).toString(16).padStart(4, '0'));
}

function nonce(counter: number): Uint8Array {
  const bytes = new Uint8Array(12);
  const view = new DataView(bytes.buffer);
  view.setUint32(4, Math.floor(counter / 0x100000000));
  view.setUint32(8, counter >>> 0);
  return bytes;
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

export type Link = {
  /** The first frame to send when the socket opens. */
  opening: string;
  /** Takes the engine's first frame. False when it is not the answer to `opening`: the socket is then of no use. */
  begin(reply: string): boolean;
  /** Seals a request. Only after `begin` took the engine's answer. */
  seal(value: unknown): string;
  /** Opens the engine's next frame. Throws when the engine did not seal it as that: the socket is then of no use. */
  open(frame: string): unknown;
};

/** One connection's seal. `key` is the 64 hex digits the host got from the engine. */
export function link(key: string): Link {
  const secret = unhex(key);
  if (!secret || secret.length !== 32) throw new Error('The engine gave no key.');
  const salt = fresh(secret);
  let toEngine: Uint8Array | null = null;
  let toInterface: Uint8Array | null = null;
  let sent = 0;
  let opened = 0;
  return {
    opening: JSON.stringify({umbratic: VERSION, salt: hex(salt)}),
    begin(reply) {
      let theirs: Uint8Array | null = null;
      try {
        const answer = JSON.parse(reply) as {umbratic?: unknown; salt?: unknown};
        if (answer.umbratic === VERSION && typeof answer.salt === 'string') theirs = unhex(answer.salt);
      } catch { /* Not the engine's answer. */ }
      if (!theirs || theirs.length !== 32) return false;
      const both = new Uint8Array(64);
      both.set(salt);
      both.set(theirs, 32);
      toEngine = hkdf(sha256, secret, both, bytesOf('umbratic interface'), 32);
      toInterface = hkdf(sha256, secret, both, bytesOf('umbratic engine'), 32);
      return true;
    },
    seal(value) {
      if (!toEngine) throw new Error('The engine is not reachable.');
      return hex(gcm(toEngine, nonce(sent++)).encrypt(bytesOf(plain(value))));
    },
    open(frame) {
      const sealed = unhex(frame);
      if (!toInterface || !sealed) throw new Error('The engine sent something unreadable.');
      return JSON.parse(textOf(gcm(toInterface, nonce(opened++)).decrypt(sealed)));
    },
  };
}
