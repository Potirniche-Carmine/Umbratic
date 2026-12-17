/** The keys of remote control (`docs/remote.md`, Keys): every key is 32 bytes. */
import {ed25519, x25519} from '@noble/curves/ed25519';
import {hkdf} from '@noble/hashes/hkdf';
import {sha256} from '@noble/hashes/sha2';
import {utf8} from './bytes';

/** The 32 bytes of a pairing secret the relay may see: `HKDF-SHA256(salt = empty, ikm = secret, info = "umbratic relay claim", 32)`. */
export function claimOf(secret: Uint8Array): Uint8Array {
  return hkdf(sha256, secret, new Uint8Array(0), utf8('umbratic relay claim'), 32);
}

/** The Ed25519 public key of a device key's 32-byte secret. */
export function devicePublic(secret: Uint8Array): Uint8Array {
  return ed25519.getPublicKey(secret);
}

/** An Ed25519 signature (64 bytes) with a device key. */
export function sign(secret: Uint8Array, message: Uint8Array): Uint8Array {
  return ed25519.sign(message, secret);
}

export function verify(publicKey: Uint8Array, message: Uint8Array, signature: Uint8Array): boolean {
  try { return ed25519.verify(signature, message, publicKey); } catch { return false; }
}

/** The X25519 public key of a session key's 32-byte secret. */
export function sessionPublic(secret: Uint8Array): Uint8Array {
  return x25519.getPublicKey(secret);
}
