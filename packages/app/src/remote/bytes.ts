/** Bytes for remote control: base64url without padding (`docs/remote.md`, Keys), UTF-8, and comparing. Runs in Hermes,
 * which may have neither `TextEncoder` nor `TextDecoder`, as well as in Node and a browser. */

const ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
const INDEX = new Int8Array(128).fill(-1);
for (let i = 0; i < ALPHABET.length; i++) INDEX[ALPHABET.charCodeAt(i)] = i;

export function toBase64url(bytes: Uint8Array): string {
  const ch = (n: number) => ALPHABET.charAt(n);
  const at = (k: number) => bytes.at(k) ?? 0;
  let out = '';
  let i = 0;
  for (; i + 2 < bytes.length; i += 3) {
    const n = (at(i) << 16) | (at(i + 1) << 8) | at(i + 2);
    out += ch(n >> 18) + ch((n >> 12) & 63) + ch((n >> 6) & 63) + ch(n & 63);
  }
  if (i < bytes.length) {
    const n = (at(i) << 16) | (at(i + 1) << 8);
    out += ch(n >> 18) + ch((n >> 12) & 63) + (i + 2 === bytes.length ? ch((n >> 6) & 63) : '');
  }
  return out;
}

/** The bytes of base64url text without padding, or null for anything else: padding, other characters, a length no
 * encoder writes, or bits left over in the last character. */
export function fromBase64url(text: string): Uint8Array | null {
  if (typeof text !== 'string' || text.length % 4 === 1) return null;
  const out = new Uint8Array(Math.floor((text.length * 3) / 4));
  let bits = 0, value = 0, at = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    const digit = code < 128 ? (INDEX.at(code) ?? -1) : -1;
    if (digit < 0) return null;
    value = (value << 6) | digit;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out[at++] = (value >> bits) & 255;
    }
  }
  if (bits && (value & ((1 << bits) - 1))) return null;
  return out;
}

const encoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;
const decoder = (() => {
  if (typeof TextDecoder === 'undefined') return null;
  try { return new TextDecoder('utf-8', {fatal: true, ignoreBOM: true}); } catch { return null; }
})();

/** UTF-8 of text; a lone half of a surrogate pair becomes U+FFFD, as `TextEncoder` does. */
export function utf8(text: string): Uint8Array {
  return encoder ? encoder.encode(text) : encodeUtf8(text);
}

/** `utf8` by hand, for a runtime without `TextEncoder`. */
export function encodeUtf8(text: string): Uint8Array {
  const out: number[] = [];
  for (let i = 0; i < text.length; i++) {
    let code = text.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        code = 0x10000 + ((code - 0xd800) << 10) + (next - 0xdc00);
        i++;
      } else code = 0xfffd;
    } else if (code >= 0xd800 && code <= 0xdfff) code = 0xfffd;
    if (code < 0x80) out.push(code);
    else if (code < 0x800) out.push(0xc0 | (code >> 6), 0x80 | (code & 63));
    else if (code < 0x10000) out.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 63), 0x80 | (code & 63));
    else out.push(0xf0 | (code >> 18), 0x80 | ((code >> 12) & 63), 0x80 | ((code >> 6) & 63), 0x80 | (code & 63));
  }
  return Uint8Array.from(out);
}

/** Text of UTF-8 bytes. Throws on bytes that are not UTF-8, so a broken message is never half read. */
export function fromUtf8(bytes: Uint8Array): string {
  if (!decoder) return decodeUtf8(bytes);
  try { return decoder.decode(bytes); } catch { throw new Error('Not UTF-8.'); }
}

/** `fromUtf8` by hand, for a runtime without `TextDecoder`. */
export function decodeUtf8(bytes: Uint8Array): string {
  const len = bytes.length;
  if (!len) return '';
  const parts: string[] = [];
  const units: number[] = [];
  const bad = (): never => { throw new Error('Not UTF-8.'); };
  const flush = () => {
    if (!units.length) return;
    parts.push(String.fromCharCode.apply(null, units));
    units.length = 0;
  };
  const pushUnit = (u: number) => {
    units.push(u);
    if (units.length === 8192) flush();
  };
  for (let i = 0; i < len;) {
    // Fast path for contiguous ASCII runs (JSON keys, base64 payloads, identifiers).
    const b = bytes.at(i);
    if (b === undefined) break;
    if (b < 0x80) {
      for (let next: number | undefined; i < len && (next = bytes.at(i)) !== undefined && next < 0x80; i++) pushUnit(next);
      continue;
    }
    let code: number, extra: number, min: number;
    if (b >= 0xc2 && b < 0xe0) { code = b & 31; extra = 1; min = 0x80; }
    else if (b >= 0xe0 && b < 0xf0) { code = b & 15; extra = 2; min = 0x800; }
    else if (b >= 0xf0 && b < 0xf5) { code = b & 7; extra = 3; min = 0x10000; }
    else return bad();
    if (i + extra >= len) bad();
    for (let k = 1; k <= extra; k++) {
      const c = bytes.at(i + k);
      if (c === undefined || (c & 0xc0) !== 0x80) return bad();
      code = (code << 6) | (c & 63);
    }
    if (code < min || code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff)) bad();
    i += extra + 1;
    if (code >= 0x10000) {
      code -= 0x10000;
      if (units.length >= 8191) flush();
      units.push(0xd800 + (code >> 10), 0xdc00 + (code & 1023));
    } else {
      pushUnit(code);
    }
  }
  flush();
  return parts.join('');
}

export function concat(...parts: Uint8Array[]): Uint8Array {
  let length = 0;
  for (const part of parts) length += part.length;
  const out = new Uint8Array(length);
  let at = 0;
  for (const part of parts) { out.set(part, at); at += part.length; }
  return out;
}

/** Whether two byte strings are the same, in a time that does not depend on where they differ. */
export function equal(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= (a.at(i) ?? 0) ^ (b.at(i) ?? 0);
  return diff === 0;
}
