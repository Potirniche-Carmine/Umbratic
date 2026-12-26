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

/** What the phone's top status banner shows, or null when the link is up. */
export type PhoneBanner = {
  text: string;
  /** True while connecting/reconnecting (shows a small spinner beside the text). */
  spinning: boolean;
  /** True when the banner is tappable to resume (paused or replaced). */
  tappable: boolean;
};

/** The quiet centered label shown before the first snapshot arrives when pairing or switching computers. */
export function phoneConnectingLabel(firstPairing: boolean, computer: string): string {
  if (firstPairing) return 'Pairing…';
  const name = computer.trim();
  return name ? `Connecting to ${name}…` : 'Connecting…';
}

/** What the phone's banner says for the current link state, snapshot presence, and error. */
export function phoneConnectionBanner(
  state: RemoteState,
  words: string | null,
  hasSnapshot: boolean,
  apiError: string | null,
  /** An open chat says what went wrong itself, by the message box. */
  inChat = false,
): PhoneBanner | null {
  const text = words ?? (hasSnapshot && inChat ? null : apiError) ?? (hasSnapshot ? null : 'Connecting…');
  if (!text) return null;
  const tappable = state.kind === 'paused' || state.kind === 'replaced';
  const spinning = (!hasSnapshot && !apiError && state.kind === 'connecting' && !state.unreachable)
    || (!!words && state.kind === 'connecting' && !state.unreachable);
  return {text, spinning, tappable};
}
