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
const HEX_BYTE: string[] = Array.from({length: 256}, (_, value) => value.toString(16).padStart(2, '0'));
const UNHEX = new Int8Array(128).fill(-1);
for (let i = 0; i < 10; i++) UNHEX[48 + i] = i;
for (let i = 0; i < 6; i++) UNHEX[97 + i] = 10 + i;

const textEncoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;
const textDecoder = (() => {
  if (typeof TextDecoder === 'undefined') return null;
  try { return new TextDecoder('utf-8'); } catch { return null; }
})();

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

function textOf(bytes: Uint8Array): string {
  if (textDecoder) return textDecoder.decode(bytes);
  let text = '';
  for (let start = 0; start < bytes.length; start += 8192) text += String.fromCharCode.apply(null, bytes.subarray(start, start + 8192) as unknown as number[]);
  return text;
}

const NON_ASCII_TEST = /[^\x00-\x7f]/;
const NON_ASCII_ALL = /[\u0080-\uffff]/g;
const LONE_SURROGATE = /[\ud800-\udbff][\udc00-\udfff]|[\ud800-\udfff]/g;
const escapeNonAscii = (character: string) => {
  const code = character.charCodeAt(0);
  return '\\u' + HEX_BYTE[code >> 8] + HEX_BYTE[code & 255];
};

/**
 * JSON in ASCII alone, so neither end needs a UTF-8 coder: every other character is written as `\uXXXX`. Half of a
 * character pair on its own, which JSON cannot carry, becomes the replacement character.
 */
function plain(value: unknown): string {
  let json = JSON.stringify(value);
  // ES2019+ `JSON.stringify` escapes lone surrogates as `\ud800`..`\udfff`; only run the replacer path if seen.
  if (json.indexOf('\\ud') >= 0) {
    const whole = (text: string) => text.replace(LONE_SURROGATE, found => (found.length === 2 ? found : '\ufffd'));
    json = JSON.stringify(value, (_name, part: unknown) => (typeof part === 'string' ? whole(part) : part));
  }
  return NON_ASCII_TEST.test(json) ? json.replace(NON_ASCII_ALL, escapeNonAscii) : json;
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
