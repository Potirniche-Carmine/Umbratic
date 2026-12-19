/**
 * Pairing input: a 16-word pairing phrase (`phrase.ts`), or the `umbratic://pair?…` link shown as a QR code
 * (`docs/remote.md`, Pairing). Read by hand: Hermes may have no full `URL`.
 */
import {fromBase64url} from './bytes';
import {parsePhrase} from './phrase';

export type Pairing = {
  /** The relay's origin, without a trailing slash: `https://relay.example.com`, or a computer's Tailscale address,
   * `http://100.101.102.103:24512`. */
  relay: string;
  /** 16 bytes (or 8 bytes for a short-id relay phrase) in base64url. */
  pairingId: string;
  /** The computer's X25519 public key (known from a QR link, or null for a 16-word phrase until learned via XXpsk0). */
  computerKey: Uint8Array | null;
  secret: Uint8Array;
  /** Optional Tailscale MagicDNS hostname (saved when entered explicitly so IP changes auto-recover). */
  computerDns?: string;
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
export function isTailscaleIp(host: string): boolean {
  return tailscale(host);
}

function tailscale(host: string): boolean {
  const octets = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host)?.slice(1);
  if (!octets || octets.some(octet => (octet.length > 1 && octet[0] === '0') || Number(octet) > 255)) return false;
  return octets[0] === '100' && Number(octets[1]) >= 64 && Number(octets[1]) <= 127;
}

/** Whether a stored relay origin points straight to a computer over Tailscale (or debug loopback), not an external relay. */
export function isTailscaleOrigin(relay: string): boolean {
  const match = /^http:\/\/([^:/?#\s]+)(?::\d{1,5})?$/i.exec(relay);
  if (!match) return false;
  const host = match[1].toLowerCase();
  return tailscale(host) || host === '127.0.0.1' || host === 'localhost';
}

/** Normalizes a user-typed relay address (`relay.example.com` -> `https://relay.example.com`), returning null if invalid. */
export function normalizeRelayAddress(text: string, debug: boolean): string | null {
  const trimmed = text.trim().replace(/\/+$/, '');
  if (!trimmed) return null;
  if (/^https?:\/\//i.test(trimmed)) return relayOrigin(trimmed, debug);
  const hostOnly = trimmed.split(':')[0].toLowerCase();
  const scheme = tailscale(hostOnly) || (debug && (hostOnly === '127.0.0.1' || hostOnly === 'localhost')) ? 'http' : 'https';
  return relayOrigin(`${scheme}://${trimmed}`, debug);
}

/** Parses an optional manual Tailscale override (`100.x.y.z`, `my-pc.tailnet.ts.net`, or with `:port` / `http://`). */
export function parseAddressOverride(text: string, fallbackPort: number): {host: string; port: number; scheme: 'http' | 'https' | null} | null {
  const trimmed = text.trim().replace(/\/+$/, '');
  if (!trimmed) return null;
  let scheme: 'http' | 'https' | null = null;
  let rest = trimmed;
  const withScheme = /^(https?):\/\/(.+)$/i.exec(trimmed);
  if (withScheme) {
    scheme = withScheme[1].toLowerCase() as 'http' | 'https';
    rest = withScheme[2];
  }
  if (/[/?#@\s]/.test(rest)) return null;
  const hostPort = /^([^:]+)(?::(\d{1,5}))?$/.exec(rest.toLowerCase());
  if (!hostPort) return null;
  const host = hostPort[1].replace(/\.+$/, '');
  const port = hostPort[2] !== undefined ? Number(hostPort[2]) : fallbackPort;
  if (!host || !HOST.test(host) || host.length > 253) return null;
  if (!Number.isInteger(port) || port < 1 || port > 65535 || (hostPort[2] && hostPort[2][0] === '0')) return null;
  return {host, port, scheme};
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
  if (!relay || (id?.length !== 16 && id?.length !== 8) || computerKey?.length !== 32 || secret?.length !== 32) return null;
  return {relay, pairingId, computerKey, secret};
}

export type PairInputResult =
  | {ok: true; pairing: Pairing}
  | {ok: false; error: string; needsAddress?: boolean; needsResolve?: {host: string; port: number}};

/** Parses either a 16-word pairing phrase or an `umbratic://pair?…` link, applying an optional address override. */
export function parsePairInput(
  text: string,
  options: {address?: string; resolvedIp?: string | null; debug?: boolean} = {},
): PairInputResult {
  const debug = options.debug ?? false;
  const trimmed = text.trim();
  if (!trimmed) return {ok: false, error: 'Enter the 16-word pairing phrase from your other computer.'};
  if (trimmed.startsWith(PREFIX) || /^umbratic:\/\//i.test(trimmed)) {
    const parsed = parsePairLink(trimmed, debug);
    return parsed ? {ok: true, pairing: parsed} : {ok: false, error: 'That pairing link is not valid.'};
  }
  const phrase = parsePhrase(trimmed, debug);
  if (!phrase.ok) return {ok: false, error: phrase.error};
  const address = options.address?.trim() ?? '';
  if (phrase.value.kind === 'relay') {
    if (!address) return {ok: false, needsAddress: true, error: 'Enter your relay address to pair.'};
    const relay = normalizeRelayAddress(address, debug);
    if (!relay) return {ok: false, needsAddress: true, error: 'Enter a valid relay address, like relay.example.com.'};
    return {ok: true, pairing: {relay, pairingId: phrase.value.pairingId, computerKey: null, secret: phrase.value.secret}};
  }
  // Tailscale or debug loopback phrase: already carries its IP & port, with optional custom address/hostname override.
  let relay = phrase.value.relay;
  let computerDns: string | undefined;
  if (address) {
    const override = parseAddressOverride(address, phrase.value.port);
    if (!override) return {ok: false, error: 'Enter a Tailscale IP, MagicDNS name, or https:// address.'};
    if (override.scheme === 'https') {
      const origin = relayOrigin(`https://${override.host}${address.includes(':') && !address.endsWith('://') ? `:${override.port}` : ''}`, debug);
      if (!origin) return {ok: false, error: 'Enter a valid address.'};
      relay = origin;
    } else if (tailscale(override.host) || (debug && (override.host === '127.0.0.1' || override.host === 'localhost'))) {
      relay = `http://${override.host}:${override.port}`;
    } else if (options.resolvedIp && (tailscale(options.resolvedIp) || (debug && options.resolvedIp === '127.0.0.1'))) {
      relay = `http://${options.resolvedIp}:${override.port}`;
      computerDns = override.host;
    } else {
      return {ok: false, needsResolve: {host: override.host, port: override.port}, error: `Could not find ${override.host} on Tailscale.`};
    }
  }
  return {
    ok: true,
    pairing: {
      relay,
      pairingId: phrase.value.pairingId,
      computerKey: null,
      secret: phrase.value.secret,
      ...(computerDns ? {computerDns} : null),
    },
  };
}

/** The relay's host, for asking "Pair with <host>?". */
export function relayHost(relay: string): string {
  return relay.replace(/^https?:\/\//, '');
}
