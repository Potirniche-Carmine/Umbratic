/**
 * Random bytes for the phone's keys and the handshake's ephemerals: only from the system's secure source. The iOS app
 * sets that from its native module at start; elsewhere `crypto.getRandomValues` serves where it exists. There is no
 * fallback: without a source, asking fails loudly.
 */
let source: ((bytes: Uint8Array) => void) | null = null;

/** Sets where random bytes come from: a function that fills the array it is given (null: the system's, if any). */
export function setRandomSource(fill: ((bytes: Uint8Array) => void) | null) {
  source = fill;
}

export function randomBytes(n: number): Uint8Array {
  const bytes = new Uint8Array(n);
  if (source) source(bytes);
  else {
    const system = (globalThis as {crypto?: {getRandomValues?: (bytes: Uint8Array) => Uint8Array}}).crypto;
    if (typeof system?.getRandomValues !== 'function') throw new Error('This device gave no secure random numbers.');
    system.getRandomValues(bytes);
  }
  return bytes;
}
