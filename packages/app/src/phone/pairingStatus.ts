import type {RemoteState, StoredPairing} from '../remote/client';

/** Maximum time to show the full-screen waiting spinner before falling back to the normal screens. */
export const PAIRING_WAIT_MAX_MS = 10_000;

/** Whether a pairing has not finished its first claim and handshake yet. */
export function isFirstPairing(pairing: Pick<StoredPairing, 'claimed' | 'secret'>): boolean {
  return !pairing.claimed || pairing.secret !== null;
}

/**
 * The quiet waiting label while the screen has no snapshot yet, or null when the app should show its normal screens
 * (once the snapshot arrived, any error or retry occurred, the wait cap elapsed, or the link needs its own message).
 */
export function pairingWaitLabel(
  firstPairing: boolean,
  state: RemoteState,
  hasSnapshot: boolean,
  options: {hasError?: boolean; retried?: boolean; elapsed?: boolean} = {},
): 'Pairing…' | 'Connecting…' | null {
  if (hasSnapshot || options.hasError || options.retried || options.elapsed || state.retrying) return null;
  if ((state.kind === 'connecting' && !state.unreachable) || state.kind === 'ready') {
    return firstPairing ? 'Pairing…' : 'Connecting…';
  }
  return null;
}
