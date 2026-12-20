import type {RemoteState, StoredPairing} from '../remote/client';

/** Whether a pairing has not finished its first claim and handshake yet. */
export function isFirstPairing(pairing: Pick<StoredPairing, 'claimed' | 'secret'>): boolean {
  return !pairing.claimed || pairing.secret !== null;
}

/**
 * The quiet waiting label while the screen has no snapshot yet, or null when the app should show its normal screens
 * (either the snapshot arrived, or the link is in a state that needs its own message or button).
 */
export function pairingWaitLabel(
  firstPairing: boolean,
  state: RemoteState,
  hasSnapshot: boolean,
): 'Pairing…' | 'Connecting…' | null {
  if (hasSnapshot) return null;
  if ((state.kind === 'connecting' && !state.unreachable) || state.kind === 'ready') {
    return firstPairing ? 'Pairing…' : 'Connecting…';
  }
  return null;
}
