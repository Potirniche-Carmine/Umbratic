/**
 * The Noise handshakes of remote control (`docs/remote.md`, Session), exact to the Noise Protocol Framework
 * (revision 34):
 * - `Noise_IK_25519_AESGCM_SHA256` for every session after pairing.
 * - `Noise_IKpsk2_25519_AESGCM_SHA256` for the first session from a QR / link (computer's key known).
 * - `Noise_XXpsk0_25519_AESGCM_SHA256` for the first session from a 16-word phrase (computer's key learned).
 * The phone or joining desktop is the initiator; the responder is here for tests and the scripted computer.
 *
 *   IK:     <- s  ...  -> e, es, s, ss   <- e, ee, se            (psk2 closes message 2)
 *   XXpsk0:            -> psk, e         <- e, ee, s, es   -> s, se
 */
import {x25519} from '@noble/curves/ed25519';
import {gcm} from '@noble/ciphers/aes';
import {hmac} from '@noble/hashes/hmac';
import {sha256} from '@noble/hashes/sha2';
import {concat, utf8} from './bytes';
import {randomBytes} from './random';

const DHLEN = 32;
const HASHLEN = 32;
const TAGLEN = 16;
/** The longest Noise message. */
export const MAX_MESSAGE = 65535;
const EMPTY = new Uint8Array(0);

function getSubtle(): SubtleCrypto | null {
  const c = (globalThis as {crypto?: {subtle?: SubtleCrypto}}).crypto;
  return c?.subtle && typeof c.subtle.importKey === 'function' ? c.subtle : null;
}

/** One direction's key and count after the handshake (or during it). */
export class CipherState {
  private k: Uint8Array | null = null;
  private n = 0;
  private subtleKey: CryptoKey | null = null;
  private subtleKeyPromise: Promise<CryptoKey | null> | null = null;

  constructor(key?: Uint8Array) { if (key) this.k = key; }

  hasKey(): boolean { return this.k !== null; }

  /** Whether hardware-accelerated WebCrypto AES-GCM is available for this cipher. */
  get hasSubtle(): boolean { return this.k !== null && getSubtle() !== null; }

  /** Starts importing the raw AES-256-GCM key into WebCrypto ahead of the first transport frame. */
  prepareSubtle(): void {
    if (!this.k || this.subtleKeyPromise) return;
    const subtle = getSubtle();
    if (!subtle) return;
    const raw = this.k;
    this.subtleKeyPromise = subtle
      .importKey('raw', raw as BufferSource, 'AES-GCM', false, ['encrypt', 'decrypt'])
      .then(key => { this.subtleKey = key; return key; }, () => null);
  }

  private nonceOf(counter: number): Uint8Array {
    if (counter >= Number.MAX_SAFE_INTEGER) throw new Error('Noise nonce used up.');
    // AES-256-GCM's nonce in Noise: four zero bytes, then the count, most significant byte first.
    const out = new Uint8Array(12);
    let n = counter;
    for (let i = 11; i >= 4; i--) { out[i] = n % 256; n = Math.floor(n / 256); }
    return out;
  }

  private nonce(): Uint8Array {
    return this.nonceOf(this.n);
  }

  encryptWithAd(ad: Uint8Array, plaintext: Uint8Array): Uint8Array {
    if (!this.k) return plaintext;
    const out = gcm(this.k, this.nonce(), ad).encrypt(plaintext);
    this.n++;
    return out;
  }

  /** Throws when the ciphertext does not open; the count then stays as it was. */
  decryptWithAd(ad: Uint8Array, ciphertext: Uint8Array): Uint8Array {
    if (!this.k) return ciphertext;
    const out = gcm(this.k, this.nonce(), ad).decrypt(ciphertext);
    this.n++;
    return out;
  }

  /** Hardware-accelerated AES-GCM encryption when WebCrypto is available (falls back to sync JS AES-GCM).
   * Allocates its Noise nonce counter synchronously so pipelined chunks preserve exact order. */
  async encryptWithAdAsync(ad: Uint8Array, plaintext: Uint8Array): Promise<Uint8Array> {
    if (!this.k) return plaintext;
    const counter = this.n++;
    const iv = this.nonceOf(counter);
    const subtle = getSubtle();
    if (subtle) {
      if (!this.subtleKey) {
        this.prepareSubtle();
        await this.subtleKeyPromise;
      }
      if (this.subtleKey) {
        const algo: AesGcmParams = ad.length ? {name: 'AES-GCM', iv: iv as BufferSource, additionalData: ad as BufferSource} : {name: 'AES-GCM', iv: iv as BufferSource};
        return new Uint8Array(await subtle.encrypt(algo, this.subtleKey, plaintext as BufferSource));
      }
    }
    return gcm(this.k, iv, ad).encrypt(plaintext);
  }

  /** Hardware-accelerated AES-GCM decryption when WebCrypto is available (falls back to sync JS AES-GCM).
   * Allocates its Noise nonce counter synchronously so pipelined chunks decrypt concurrently; callers must end the
   * session on failure (as Noise transport does). */
  async decryptWithAdAsync(ad: Uint8Array, ciphertext: Uint8Array): Promise<Uint8Array> {
    if (!this.k) return ciphertext;
    const counter = this.n++;
    const iv = this.nonceOf(counter);
    const subtle = getSubtle();
    if (subtle) {
      if (!this.subtleKey) {
        this.prepareSubtle();
        await this.subtleKeyPromise;
      }
      if (this.subtleKey) {
        const algo: AesGcmParams = ad.length ? {name: 'AES-GCM', iv: iv as BufferSource, additionalData: ad as BufferSource} : {name: 'AES-GCM', iv: iv as BufferSource};
        return new Uint8Array(await subtle.decrypt(algo, this.subtleKey, ciphertext as BufferSource));
      }
    }
    return gcm(this.k, iv, ad).decrypt(ciphertext);
  }
}

/** HKDF as Noise defines it, with HMAC-SHA256: two or three outputs. */
function hkdf(ck: Uint8Array, ikm: Uint8Array, outputs: 2 | 3): Uint8Array[] {
  const temp = hmac(sha256, ck, ikm);
  const one = hmac(sha256, temp, Uint8Array.of(1));
  const two = hmac(sha256, temp, concat(one, Uint8Array.of(2)));
  if (outputs === 2) return [one, two];
  return [one, two, hmac(sha256, temp, concat(two, Uint8Array.of(3)))];
}

class SymmetricState {
  ck: Uint8Array;
  h: Uint8Array;
  cipher = new CipherState();

  constructor(name: string) {
    const bytes = utf8(name);
    if (bytes.length <= HASHLEN) {
      this.h = new Uint8Array(HASHLEN);
      this.h.set(bytes);
    } else this.h = sha256(bytes);
    this.ck = this.h;
  }

  mixKey(ikm: Uint8Array) {
    const [ck, k] = hkdf(this.ck, ikm, 2);
    this.ck = ck;
    this.cipher = new CipherState(k);
  }

  mixHash(data: Uint8Array) { this.h = sha256(concat(this.h, data)); }

  mixKeyAndHash(ikm: Uint8Array) {
    const [ck, h, k] = hkdf(this.ck, ikm, 3);
    this.ck = ck;
    this.mixHash(h);
    this.cipher = new CipherState(k);
  }

  encryptAndHash(plaintext: Uint8Array): Uint8Array {
    const out = this.cipher.encryptWithAd(this.h, plaintext);
    this.mixHash(out);
    return out;
  }

  decryptAndHash(ciphertext: Uint8Array): Uint8Array {
    const out = this.cipher.decryptWithAd(this.h, ciphertext);
    this.mixHash(ciphertext);
    return out;
  }

  split(): [CipherState, CipherState] {
    const [one, two] = hkdf(this.ck, EMPTY, 2);
    return [new CipherState(one), new CipherState(two)];
  }
}

type KeyPair = {secret: Uint8Array; public: Uint8Array};
function keyPair(secret: Uint8Array): KeyPair { return {secret, public: x25519.getPublicKey(secret)}; }
function dh(secret: Uint8Array, publicKey: Uint8Array): Uint8Array { return x25519.getSharedSecret(secret, publicKey); }

const IK_MESSAGES: string[][] = [['e', 'es', 's', 'ss'], ['e', 'ee', 'se']];
const XXPSK0_MESSAGES: string[][] = [['psk', 'e'], ['e', 'ee', 's', 'es'], ['s', 'se']];

export type HandshakePattern = 'IK' | 'XXpsk0';

export type HandshakeOptions = {
  prologue: Uint8Array;
  /** This end's static X25519 secret. */
  s: Uint8Array;
  /** With `IK` + psk: `IKpsk2`; with `IK` without psk: `IK`; with `XXpsk0`: required 32-byte psk. */
  psk?: Uint8Array | null;
  /** The handshake pattern: defaults to `IK` (`IK` / `IKpsk2`). */
  pattern?: HandshakePattern;
  /** The ephemeral secret, for test vectors; fresh random bytes otherwise. */
  e?: Uint8Array;
};

/** One handshake, as initiator or responder. After all messages, `split` gives the two directions' keys. */
export class Handshake {
  private state: SymmetricState;
  private sKey: KeyPair;
  private eKey: KeyPair | null = null;
  private psk: Uint8Array | null;
  private pattern: HandshakePattern;
  private messages: string[][];
  private given: Uint8Array | undefined;
  private index = 0;
  /** The other end's static key: known from the start in `IK` (initiator), learned from `s` in `XXpsk0` or responder. */
  remoteStatic: Uint8Array | null;
  private remoteEphemeral: Uint8Array | null = null;

  constructor(readonly initiator: boolean, options: HandshakeOptions & {rs?: Uint8Array}) {
    this.pattern = options.pattern ?? 'IK';
    this.psk = options.psk ?? null;
    if (this.psk && this.psk.length !== 32) throw new Error('A psk is 32 bytes.');
    if (this.pattern === 'XXpsk0' && !this.psk) throw new Error('XXpsk0 needs a 32-byte psk.');
    const name = this.pattern === 'XXpsk0'
      ? 'Noise_XXpsk0_25519_AESGCM_SHA256'
      : `Noise_${this.psk ? 'IKpsk2' : 'IK'}_25519_AESGCM_SHA256`;
    this.messages = this.pattern === 'XXpsk0' ? XXPSK0_MESSAGES : IK_MESSAGES;
    this.state = new SymmetricState(name);
    this.sKey = keyPair(options.s);
    this.given = options.e;
    this.state.mixHash(options.prologue);
    if (this.pattern === 'IK') {
      // The responder's static key is known before the first message.
      this.remoteStatic = initiator ? (options.rs ?? null) : null;
      if (initiator && (!this.remoteStatic || this.remoteStatic.length !== DHLEN)) throw new Error('IK needs the responder\'s static key.');
      this.state.mixHash(initiator ? this.remoteStatic! : this.sKey.public);
    } else {
      this.remoteStatic = null;
    }
  }

  /** The handshake hash, once all messages went. */
  get hash(): Uint8Array { return this.state.h; }

  /** Whether all handshake messages went. */
  get done(): boolean { return this.index >= this.messages.length; }

  private tokens(): string[] {
    const tokens = this.messages[this.index];
    if (!tokens) throw new Error('The handshake is over.');
    return this.pattern === 'IK' && this.index === 1 && this.psk ? [...tokens, 'psk'] : tokens;
  }

  private dhOf(token: string): Uint8Array {
    // The first letter names the initiator's key, the second the responder's: es is the initiator's ephemeral with
    // the responder's static.
    const mineFirst = this.initiator;
    const mine = (mineFirst ? token[0] : token[1]) === 'e' ? this.eKey : this.sKey;
    const theirs = (mineFirst ? token[1] : token[0]) === 'e' ? this.remoteEphemeral : this.remoteStatic;
    if (!mine || !theirs) throw new Error('A key of the handshake is missing.');
    return dh(mine.secret, theirs);
  }

  writeMessage(payload: Uint8Array): Uint8Array {
    if ((this.index % 2 === 0) !== this.initiator) throw new Error('Not this end\'s turn.');
    const parts: Uint8Array[] = [];
    for (const token of this.tokens()) {
      if (token === 'e') {
        this.eKey = keyPair(this.given ?? randomBytes(DHLEN));
        parts.push(this.eKey.public);
        this.state.mixHash(this.eKey.public);
        if (this.psk) this.state.mixKey(this.eKey.public);
      } else if (token === 's') {
        parts.push(this.state.encryptAndHash(this.sKey.public));
      } else if (token === 'psk') {
        this.state.mixKeyAndHash(this.psk!);
      } else {
        this.state.mixKey(this.dhOf(token));
      }
    }
    parts.push(this.state.encryptAndHash(payload));
    this.index++;
    const message = concat(...parts);
    if (message.length > MAX_MESSAGE) throw new Error('A Noise message is at most 65535 bytes.');
    return message;
  }

  /** The payload of the other end's message. Throws when it does not open: the handshake is then of no use. */
  readMessage(message: Uint8Array): Uint8Array {
    if ((this.index % 2 === 0) === this.initiator) throw new Error('Not the other end\'s turn.');
    if (message.length > MAX_MESSAGE) throw new Error('A Noise message is at most 65535 bytes.');
    let at = 0;
    const take = (n: number) => {
      if (at + n > message.length) throw new Error('The handshake message is too short.');
      const out = message.subarray(at, at + n);
      at += n;
      return out;
    };
    for (const token of this.tokens()) {
      if (token === 'e') {
        this.remoteEphemeral = Uint8Array.from(take(DHLEN));
        this.state.mixHash(this.remoteEphemeral);
        if (this.psk) this.state.mixKey(this.remoteEphemeral);
      } else if (token === 's') {
        const sealed = take(this.state.cipher.hasKey() ? DHLEN + TAGLEN : DHLEN);
        this.remoteStatic = Uint8Array.from(this.state.decryptAndHash(sealed));
      } else if (token === 'psk') {
        this.state.mixKeyAndHash(this.psk!);
      } else {
        this.state.mixKey(this.dhOf(token));
      }
    }
    const payload = this.state.decryptAndHash(message.subarray(at));
    this.index++;
    return payload;
  }

  /** The keys for what the initiator sends and what the responder sends, after all messages. */
  split(): {send: CipherState; receive: CipherState} {
    if (!this.done) throw new Error('The handshake is not over.');
    const [one, two] = this.state.split();
    return this.initiator ? {send: one, receive: two} : {send: two, receive: one};
  }
}

export function initiator(options: HandshakeOptions & {rs: Uint8Array}): Handshake {
  return new Handshake(true, options);
}

export function responder(options: HandshakeOptions): Handshake {
  return new Handshake(false, options);
}

export function initiatorPhrase(options: Omit<HandshakeOptions, 'pattern' | 'psk'> & {psk: Uint8Array}): Handshake {
  return new Handshake(true, {...options, pattern: 'XXpsk0'});
}

export function responderPhrase(options: Omit<HandshakeOptions, 'pattern' | 'psk'> & {psk: Uint8Array}): Handshake {
  return new Handshake(false, {...options, pattern: 'XXpsk0'});
}
