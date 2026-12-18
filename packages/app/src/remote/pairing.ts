/**
 * The pairing link the computer shows as a QR (`docs/remote.md`, Pairing):
 * `umbratic://pair?v=1&r=<relay origin, percent-encoded>&p=<pairing id>&k=<computer's X25519 public key>&s=<secret>`.
 * Read by hand: Hermes may have no full `URL`.
 */
import {fromBase64url} from './bytes';

export type Pairing = {
  /** The relay's origin, without a trailing slash: `https://relay.umbratic.ai`, or a computer's Tailscale address,
   * `http://100.101.102.103:51820`. */
  relay: string;
  /** 16 bytes in base64url, as the link has it. */
  pairingId: string;
  computerKey: Uint8Array;
  secret: Uint8Array;
};

const PREFIX = 'umbratic://pair?';
const HOST = /^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/;

/** The relay's origin as `r` gives it, or null. Only `https`, except `http` to a Tailscale address (`100.64.0.0/10`,
 * where Tailscale encrypts between the devices and the session is sealed end to end on top), and to `127.0.0.1` and
 * `localhost` in a debug build; any port. No user, path, query or fragment. */
export function relayOrigin(text: string, debug: boolean): string | null {
  const match = /^(https?):\/\/([^/?#@\s]+)\/?$/i.exec(text);
  if (!match) return null;
  const scheme = match[1].toLowerCase();
  const hostPort = /^([^:]+)(?::(\d{1,5}))?$/.exec(match[2].toLowerCase());
  if (!hostPort) return null;
  const [, host, port] = hostPort;
  if (port !== undefined && (Number(port) < 1 || Number(port) > 65535 || port[0] === '0')) return null;
  if (!HOST.test(host) || host.length > 253) return null;
  if (scheme === 'http' && !tailscale(host) && !(debug && (host === '127.0.0.1' || host === 'localhost'))) return null;
  return `${scheme}://${host}${port ? `:${port}` : ''}`;
}

/** Whether the host is an IPv4 address in Tailscale's range, `100.64.0.0/10`: 100.64.x.x to 100.127.x.x. */
function tailscale(host: string): boolean {
  const octets = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host)?.slice(1);
  if (!octets || octets.some(octet => (octet.length > 1 && octet[0] === '0') || Number(octet) > 255)) return false;
  return octets[0] === '100' && Number(octets[1]) >= 64 && Number(octets[1]) <= 127;
}

/** What a pairing link says, or null for anything the page does not allow. */
export function parsePairLink(text: string, debug: boolean): Pairing | null {
  if (typeof text !== 'string') return null;
  const link = text.trim();
  if (!link.startsWith(PREFIX) || link.includes('#')) return null;
  const params = new Map<string, string>();
  for (const part of link.slice(PREFIX.length).split('&')) {
    const equals = part.indexOf('=');
    if (equals <= 0) return null;
    const name = part.slice(0, equals);
    let value: string;
    try { value = decodeURIComponent(part.slice(equals + 1).replace(/\+/g, '%20')); } catch { return null; }
    if (params.has(name)) return null;
    params.set(name, value);
  }
  if (params.get('v') !== '1') return null;
  const relay = relayOrigin(params.get('r') ?? '', debug);
  const pairingId = params.get('p') ?? '';
  const id = fromBase64url(pairingId);
  const computerKey = fromBase64url(params.get('k') ?? '');
  const secret = fromBase64url(params.get('s') ?? '');
  if (!relay || id?.length !== 16 || computerKey?.length !== 32 || secret?.length !== 32) return null;
  return {relay, pairingId, computerKey, secret};
}

/** The relay's host, for asking "Pair with <host>?". */
export function relayHost(relay: string): string {
  return relay.replace(/^https?:\/\//, '');
}
