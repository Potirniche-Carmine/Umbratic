/**
 * The system's secure random numbers from a host's native `UmbraticRandom` module (native/shared/UMRandom.mm on the
 * iPhone and the Mac, UmbraticRandomModule on Windows): `bytes(count)` gives base64url, or null when it has none.
 */
import {fromBase64url} from './bytes';
import {setRandomSource} from './random';

export type RandomModule = {bytes(count: number): string | null};

const NO_RANDOM = 'This build of Umbratic has no secure random numbers.';

/** A fill for setRandomSource that asks the module, and throws rather than hand back fewer bytes than asked for. */
export function nativeRandom(module: RandomModule) {
  return (bytes: Uint8Array) => {
    const filled = fromBase64url(module.bytes(bytes.length) ?? '');
    if (!filled || filled.length !== bytes.length) throw new Error('This device gave no secure random numbers.');
    bytes.set(filled);
  };
}

/**
 * Takes random numbers from the module when there is one; without it `crypto.getRandomValues` serves where it exists
 * (the browser preview). Gives the reason pairing cannot work when there is neither, otherwise null.
 */
export function installRandom(module: RandomModule | undefined): string | null {
  if (module) {
    setRandomSource(nativeRandom(module));
    return null;
  }
  const system = (globalThis as {crypto?: {getRandomValues?: unknown}}).crypto;
  return typeof system?.getRandomValues === 'function' ? null : NO_RANDOM;
}
