/**
 * The phone's link to the engine on a computer, through the relay (`docs/remote.md`). It offers what `Engine` offers
 * (`EngineLink`), so the interface works the same over it: typed requests, the events the engine sends, `behind`, and
 * a status that is `open` while a session is up. What the relay says beyond that is in `state`.
 *
 * Claim the pairing once, join the room (challenge and hello), and every time both ends are there begin a Noise
 * session (`noise.ts`); every message then goes in sealed chunks (`chunks.ts`).
 */
import {coalesceEvents, EVENT_BATCH_MS, type EngineLink, type EngineStatus} from '../engine';
import type {Events, Methods} from '../protocol';
import {StreamTexts} from '../streamText';
import {READS} from '../unreachable';
import {concat, fromBase64url, fromUtf8, toBase64url, utf8} from './bytes';
import {Assembler, chunksOf, MAX_FROM_COMPUTER, MAX_FROM_PHONE} from './chunks';
import {claimOf, devicePublic, sign} from './keys';
import {CipherState, Handshake, initiator, initiatorPhrase} from './noise';
import {isTailscaleIp, isTailscaleOrigin, type Pairing} from './pairing';
import {randomBytes} from './random';

/** What the device keeps of a pairing, in the Keychain or `environments.json`. Bytes are base64url. */
export type StoredPairing = {
  v: 1;
  relay: string;
  pairingId: string;
  /** The computer's X25519 public key; null for an unfinished 16-word phrase pairing until learned in XXpsk0. */
  computerKey: string | null;
  /** The pairing secret, the `psk` of the first handshake; null once that handshake succeeded. */
  secret: string | null;
  /** This device's Ed25519 device key and X25519 session key, the 32-byte secrets. */
  deviceKey: string;
  sessionKey: string;
  /** Whether the relay took the claim. */
  claimed: boolean;
  computerName?: string;
  /** The computer's Tailscale MagicDNS name, used to re-resolve if its Tailscale IP changes. */
  computerDns?: string;
};

/** A new pairing from a link or 16-word phrase: this device's two keys made now, not yet claimed. */
export function newPairing(link: Pairing, random: (n: number) => Uint8Array = randomBytes): StoredPairing {
  return {
    v: 1,
    relay: link.relay,
    pairingId: link.pairingId,
    computerKey: link.computerKey ? toBase64url(link.computerKey) : null,
    secret: toBase64url(link.secret),
    deviceKey: toBase64url(random(32)),
    sessionKey: toBase64url(random(32)),
    claimed: false,
    ...(link.computerDns ? {computerDns: link.computerDns} : null),
  };
}

/** A kept pairing read back, or null when it is not one. */
export function readPairing(value: unknown): StoredPairing | null {
  if (!value || typeof value !== 'object') return null;
  const p = value as Record<string, unknown>;
  const key = (name: string) => typeof p[name] === 'string' && fromBase64url(p[name] as string)?.length === 32;
  if (p.v !== 1 || typeof p.relay !== 'string' || typeof p.pairingId !== 'string' || typeof p.claimed !== 'boolean') return null;
  const hasSecret = key('secret');
  const hasComputer = key('computerKey');
  // A phrase pairing may have `computerKey: null` only while `secret` is still present before the first handshake.
  if (!(hasComputer || (p.computerKey === null && hasSecret))) return null;
  if (!key('deviceKey') || !key('sessionKey') || !(p.secret === null || hasSecret)) return null;
  if (p.computerName !== undefined && typeof p.computerName !== 'string') return null;
  if (p.computerDns !== undefined && typeof p.computerDns !== 'string') return null;
  return p as unknown as StoredPairing;
}

export type RemoteKind = 'connecting' | 'offline' | 'ready' | 'paused' | 'replaced' | 'limited' | 'unpaired' | 'failed';

/**
 * Where the link stands. `offline`: in the room, the computer is not. `paused`: the relay paused an idle phone (4408),
 * `replaced`: this pairing joined from elsewhere (4409); both wait for `resume`. `limited`: over a limit (4429), until
 * `until` where the relay said. `unpaired`: the relay does not know this phone or the pairing was revoked. `failed`:
 * the claim was refused, `message` says why.
 */
export type RemoteState = {
  kind: RemoteKind;
  until?: number | null;
  computer?: {name: string; version: string; role?: 'phone' | 'computer'} | null;
  message?: string;
  /** True once attempts have failed for `GRACE` (e.g. an offline Tailscale computer): before that it is only connecting. */
  unreachable?: boolean;
  /** True while retrying after a failed claim response (HTTP 429 or 5xx). */
  retrying?: boolean;
};

/** The few parts of a WebSocket the link uses. */
export type WebSocketLike = {
  binaryType: string;
  readyState: number;
  send(data: string | ArrayBuffer): void;
  close(code?: number, reason?: string): void;
  onopen: ((event: unknown) => void) | null;
  onmessage: ((event: {data: unknown}) => void) | null;
  onclose: ((event: {code: number; reason?: string}) => void) | null;
  onerror: ((event: unknown) => void) | null;
};

export type Timers = {
  set(run: () => void, ms: number): unknown;
  clear(handle: unknown): void;
  now(): number;
};

export type RemoteOptions = {
  pairing: StoredPairing;
  /** This device's name, as the computer lists it. */
  name: string;
  /** `'computer'` when pairing from another desktop Umbratic window (full remote control), `'phone'` otherwise. */
  kind?: 'phone' | 'computer';
  socket?: (url: string) => WebSocketLike;
  fetch?: (url: string, init: {method: string; headers: Record<string, string>; body: string; signal?: AbortSignal}) => Promise<{ok: boolean; status: number; text(): Promise<string>}>;
  timers?: Timers;
  /** A number in [0, 1) for the jitter of reconnecting. */
  jitter?: () => number;
  /** Optional resolver for a stored Tailscale MagicDNS hostname if the computer's IP changes. */
  resolveHost?: (host: string) => Promise<string | null>;
  /** Called with the pairing whenever what is kept of it changes, and with null when it is to be forgotten. */
  onPairing(updated: StoredPairing | null): void;
};

const UNREACHABLE = 'The computer is not reachable.';
const EXPIRED = 'This pairing has expired or was already used. Make a new one on your computer.';
const PING_EVERY = 15_000;
const PONG_WITHIN = 8_000;
/** The same after the computer slept or the person came back, when the old socket is often dead without saying so. */
const WAKE_PONG_WITHIN = 3_000;
const JOIN_WITHIN = 15_000;
const HANDSHAKE_WITHIN = 10_000;
const CLAIM_WITHIN = 15_000;
/** The wait after a lost connection, then after one more failure, then doubling up to the last. */
const QUICK_DELAY = 500;
const FIRST_DELAY = 1000;
const LAST_DELAY = 15_000;
/** In the room this long, a connection was a good one: the next drop starts from the shortest wait again. */
const STEADY_AFTER = 30_000;
/** How long a lost connection may take to come back before the computer is said to be out of reach. */
const GRACE = 10_000;
/** How long the computer may be missing from the room, as while it joins again itself, before it is said to be offline. */
const OFFLINE_AFTER = 5_000;
/** A connect younger than this is left to finish when the person comes back. */
const FRESH = 3_000;
/** A timer this late: the device slept. */
const SLEPT = 5_000;
const NO_AD = new Uint8Array(0);

/** Frame kinds, the first byte of every binary frame. */
const PAIR_HELLO = 1, SESSION_HELLO = 2, HELLO_ANSWER = 3, SEALED = 4, PHRASE_HELLO = 5, PHRASE_ANSWER = 6, PHRASE_FINISH = 7;

type Listener = (data: never) => void;
type Pending = {method: keyof Methods; params: unknown; resolve: (value: unknown) => void; reject: (error: Error) => void;
  /** It was already asked a second time. */
  again?: boolean};
/** Payloads below this byte count encrypt/decrypt faster synchronously in JS than hopping to WebCrypto's async pool. */
const SUBTLE_THRESHOLD = 8192;

type Session = {
  handshake: Handshake;
  pairing: boolean;
  phrase: boolean;
  send?: CipherState;
  receive?: CipherState;
  assembler: Assembler;
  sendChain: Promise<void>;
  recvChain: Promise<void>;
  sendPending: number;
  recvPending: number;
};

const defaultTimers: Timers = {
  set: (run, ms) => setTimeout(run, ms),
  clear: handle => clearTimeout(handle as ReturnType<typeof setTimeout>),
  now: () => Date.now(),
};

export class RemoteEngine implements EngineLink {
  status: EngineStatus = 'connecting';
  state: RemoteState = {kind: 'connecting', computer: null};
  private pairing: StoredPairing;
  private socket: WebSocketLike | null = null;
  private joined = false;
  private session: Session | null = null;
  private pending = new Map<number, Pending>();
  /** Asked while the connection was coming back: sent once it is, or refused once it is said not to be. */
  private queue: Pending[] = [];
  private next = 1;
  private listeners = new Map<string, Set<Listener>>();
  private statusListeners = new Set<(status: EngineStatus) => void>();
  private stateListeners = new Set<(state: RemoteState) => void>();
  private behindListeners = new Set<() => void>();
  private queuedEvents: {event: string; data: unknown}[] = [];
  private flushTimer: unknown = null;
  private streams = new StreamTexts();
  private streamResyncing = new Set<string>();
  private retry: unknown = null;
  private ping: unknown = null;
  private pong: unknown = null;
  private pongDue = 0;
  private joinTimer: unknown = null;
  private handshakeTimer: unknown = null;
  private claimTimer: unknown = null;
  private claimAbort: AbortController | null = null;
  private claimGen = 0;
  private claimingAt = 0;
  private awayTimer: unknown = null;
  /** Since when there is no session; null while there is one. */
  private lostAt: number | null;
  private joinedAt = 0;
  private connectingAt = 0;
  private attempt = 0;
  private faults = 0;
  private drops = 0;
  private resolving = false;
  private active = true;
  /** 4401 or 4403, or `close`: nothing joins again. */
  private stopped = false;
  /** 4408 or 4409: joins again only on `resume`. */
  private held = false;
  private claiming = false;
  private readonly timers: Timers;
  private readonly jitter: () => number;

  constructor(private options: RemoteOptions) {
    this.pairing = options.pairing;
    this.timers = options.timers ?? defaultTimers;
    this.jitter = options.jitter ?? Math.random;
    this.lostAt = this.timers.now();
    this.connect();
  }

  // The interface's side, as `Engine` has it.

  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> {
    // Using a paused link is the touch it waits for.
    if (this.state.kind === 'paused') this.resume();
    return new Promise((resolve, reject) => {
      const asked: Pending = {method, params, resolve: resolve as (value: unknown) => void, reject};
      if (this.session?.send && this.socket) this.ask(asked);
      else if (this.comingBack()) this.queue.push(asked);
      else reject(new Error(UNREACHABLE));
    });
  }

  private ask(asked: Pending) {
    const id = this.next++;
    let message: Uint8Array;
    try {
      message = utf8(JSON.stringify({id, method: asked.method, params: asked.params}));
      if (message.length > MAX_FROM_PHONE) throw new Error('That is too much to send to the computer at once.');
    } catch (cause) {
      asked.reject(cause instanceof Error ? cause : new Error(String(cause)));
      return;
    }
    this.pending.set(id, asked);
    const socket = this.socket!;
    const session = this.session!;
    const send = session.send!;
    const chunks = chunksOf(message);
    if (send.hasSubtle && (session.sendPending > 0 || chunks.length > 1 || chunks[0].length >= SUBTLE_THRESHOLD)) {
      session.sendPending++;
      const sealedChunks = chunks.map(chunk => send.encryptWithAdAsync(NO_AD, chunk));
      session.sendChain = session.sendChain.then(async () => {
        try {
          for (let i = 0; i < sealedChunks.length; i++) {
            let sealed: Uint8Array;
            try { sealed = await sealedChunks[i]; } catch {
              if (this.session === session && this.socket === socket) this.dropLive();
              return;
            }
            if (this.session !== session || this.socket !== socket) return;
            if (!this.sendFrame(socket, SEALED, sealed)) {
              this.dropLive();
              return;
            }
          }
        } finally {
          session.sendPending--;
        }
      });
      return;
    }
    for (const chunk of chunks) {
      if (!this.sendFrame(socket, SEALED, send.encryptWithAd(NO_AD, chunk))) {
        this.dropLive();
        return;
      }
    }
  }

  /** Whether the connection is on its way and not yet given up on. */
  private comingBack(): boolean {
    return this.active && !this.stopped && !this.held && this.state.kind === 'connecting' && !this.state.unreachable;
  }

  private refuseQueue() {
    for (const asked of this.queue.splice(0)) asked.reject(new Error(UNREACHABLE));
  }

  on<E extends keyof Events>(event: E, listener: (data: Events[E]) => void): () => void {
    let set = this.listeners.get(event);
    if (!set) { set = new Set(); this.listeners.set(event, set); }
    const added = listener as Listener;
    set.add(added);
    return () => { set.delete(added); };
  }

  onBehind(listener: () => void): () => void {
    this.behindListeners.add(listener);
    return () => { this.behindListeners.delete(listener); };
  }

  onStatus(listener: (status: EngineStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => { this.statusListeners.delete(listener); };
  }

  onState(listener: (state: RemoteState) => void): () => void {
    this.stateListeners.add(listener);
    return () => { this.stateListeners.delete(listener); };
  }

  /** The app came to the front (join again at once) or went to the background (leave the room). */
  setActive(active: boolean) {
    // Back before the room was left: the socket may have died meanwhile.
    if (active === this.active) { if (active) this.wake(); return; }
    this.active = active;
    if (!active) {
      this.clearRetry();
      this.cancelClaim();
      this.leave(1000);
      this.refuseQueue();
      return;
    }
    if (this.state.kind === 'paused') { this.resume(); return; }
    if (this.stopped || this.held) return;
    const until = this.state.kind === 'limited' ? this.state.until : null;
    if (until && until > this.timers.now()) { this.schedule(until - this.timers.now()); return; }
    this.attempt = 0;
    this.lostAt = this.timers.now();
    this.setState({kind: 'connecting'});
    this.clearRetry();
    this.connect();
  }

  /** The person came back, the network did, or a desktop switched to this environment: goes on after a pause,
   * reconnects immediately if disconnected or hung before joining, retries a stalled handshake, or probes an open
   * socket. */
  wake() {
    if (this.state.kind === 'paused' && this.active) { this.resume(); return; }
    if (this.stopped || this.held || !this.active) return;
    const until = this.state.kind === 'limited' ? this.state.until : null;
    if (until && until > this.timers.now()) return;
    if (this.claiming) {
      if (this.timers.now() - this.claimingAt < FRESH) return;
      this.cancelClaim();
      this.attempt = 0;
      this.clearRetry();
      this.connect();
      return;
    }
    if (!this.socket) {
      this.attempt = 0;
      this.clearRetry();
      this.connect();
      return;
    }
    if (this.socket && !this.joined) {
      if (this.timers.now() - this.connectingAt < FRESH) return;
      this.leave(1000);
      this.attempt = 0;
      this.clearRetry();
      this.connect();
      return;
    }
    if (this.socket && this.joined && this.session && !this.session.send) {
      this.begin(this.socket);
      return;
    }
    if (this.socket && this.joined) this.probe(this.socket, WAKE_PONG_WITHIN);
  }

  /** Asks the room to answer within `ms`: a socket that does not is of no use, though it has not said so. */
  private probe(socket: WebSocketLike, ms: number) {
    if (socket.readyState !== 1) {
      this.dropLive();
      return;
    }
    try {
      socket.send('ping');
    } catch {
      this.dropLive();
      return;
    }
    const deadline = this.timers.now() + ms;
    // Never stretch an already-shorter wake pong deadline when a periodic ping ticks right after wake().
    if (this.pong !== null && this.pongDue <= deadline) return;
    this.clearPong();
    this.pongDue = deadline;
    this.pong = this.timers.set(() => {
      if (this.socket !== socket) return;
      this.dropLive();
    }, ms);
  }

  /** Drops an unresponsive or broken socket and schedules a reconnect. */
  private dropLive() {
    this.leave(1000);
    this.lost();
    this.schedule(this.backoff());
  }

  /** The person touched to go on after a pause, or after this pairing joined from elsewhere. */
  resume() {
    if (this.stopped || !this.held) return;
    this.held = false;
    this.attempt = 0;
    this.lostAt = this.timers.now();
    this.setState({kind: 'connecting'});
    this.connect();
  }

  close() {
    this.stopped = true;
    this.clearFlushTimer();
    this.queuedEvents.length = 0;
    this.streams.reset();
    this.streamResyncing.clear();
    this.clearRetry();
    this.cancelClaim();
    this.leave(1000);
    this.refuseQueue();
  }

  // Joining the room.

  private connect() {
    if (this.stopped || this.held || !this.active || this.socket || this.claiming) return;
    if (!this.pairing.claimed) { this.claim(); return; }
    const url = `${this.pairing.relay.replace(/^http/, 'ws')}/v1/rooms/${encodeURIComponent(this.pairing.pairingId)}?role=phone`;
    let socket: WebSocketLike;
    try {
      socket = (this.options.socket ?? ((at: string) => new WebSocket(at) as unknown as WebSocketLike))(url);
    } catch {
      this.drops++;
      this.lost();
      this.tryResolveDns();
      this.schedule(this.backoff());
      return;
    }
    socket.binaryType = 'arraybuffer';
    this.socket = socket;
    this.connectingAt = this.timers.now();
    this.joined = false;
    this.clearJoinTimer();
    this.joinTimer = this.timers.set(() => {
      if (this.socket !== socket || this.joined) return;
      this.leave(1000);
      this.drops++;
      this.lost();
      this.tryResolveDns();
      this.schedule(this.backoff());
    }, JOIN_WITHIN);
    socket.onmessage = event => { if (this.socket === socket) this.receive(socket, event.data); };
    socket.onclose = event => { if (this.socket === socket) this.closed(event.code, event.reason ?? ''); };
    socket.onerror = () => undefined;
  }

  /** Claims the pairing with the relay, once, before the first join. */
  private claim() {
    const fetcher = this.options.fetch ?? (globalThis.fetch as unknown as NonNullable<RemoteOptions['fetch']>);
    const secret = fromBase64url(this.pairing.secret ?? '');
    if (!secret) { this.fail('This pairing has no secret to claim it with.'); return; }
    this.cancelClaim();
    const gen = ++this.claimGen;
    this.claiming = true;
    this.claimingAt = this.timers.now();
    const controller = typeof AbortController === 'function' ? new AbortController() : null;
    this.claimAbort = controller;
    const onClaimFailed = () => {
      if (this.claimGen !== gen) return;
      this.cancelClaim();
      if (this.stopped || !this.active) return;
      this.drops++;
      this.lost();
      this.tryResolveDns();
      this.schedule(this.backoff());
    };
    this.claimTimer = this.timers.set(onClaimFailed, CLAIM_WITHIN);
    const body = JSON.stringify({
      claim: toBase64url(claimOf(secret)),
      publicKey: toBase64url(devicePublic(fromBase64url(this.pairing.deviceKey)!)),
      name: this.options.name.slice(0, 60),
    });
    const init = {
      method: 'POST',
      headers: {'content-type': 'application/json'},
      body,
      ...(controller ? {signal: controller.signal} : null),
    };
    fetcher(`${this.pairing.relay}/api/pairings/${encodeURIComponent(this.pairing.pairingId)}/claim`, init).then(async response => {
      if (this.claimGen !== gen) return;
      this.clearClaimTimer();
      this.claimAbort = null;
      this.claiming = false;
      if (this.stopped) return;
      if (response.ok) {
        this.keep({...this.pairing, claimed: true});
        this.connect();
        return;
      }
      if (response.status >= 500 || response.status === 429) {
        this.setState({kind: 'connecting', retrying: true});
        this.schedule(this.backoff());
        return;
      }
      // No such pairing, or no longer: the computer made it too long ago, someone else used it, or it was replaced.
      if (response.status === 404 || response.status === 410) { this.fail(EXPIRED); return; }
      let message = 'The relay refused this pairing.';
      try {
        const said = JSON.parse(await response.text()) as {error?: {message?: unknown}};
        if (typeof said.error?.message === 'string' && said.error.message) message = said.error.message;
      } catch { /* The plain message. */ }
      this.fail(message);
    }, onClaimFailed);
  }

  private clearClaimTimer() {
    if (this.claimTimer !== null) this.timers.clear(this.claimTimer);
    this.claimTimer = null;
  }

  private cancelClaim() {
    this.claimGen++;
    this.clearClaimTimer();
    const controller = this.claimAbort;
    this.claimAbort = null;
    this.claiming = false;
    try { controller?.abort(); } catch { /* Ignore abort errors on older runtimes. */ }
  }

  /** If a Tailscale computer's IP changed, re-resolve its stored MagicDNS name and reconnect immediately. */
  private tryResolveDns() {
    const dns = this.pairing.computerDns;
    const resolveHost = this.options.resolveHost;
    if (!dns || !resolveHost || this.resolving || this.drops < 2 || !isTailscaleOrigin(this.pairing.relay)) return;
    const match = /^http:\/\/([^:/?#\s]+)(:\d{1,5})?$/i.exec(this.pairing.relay);
    if (!match) return;
    const [, currentHost, portPart = ''] = match;
    this.resolving = true;
    resolveHost(dns).then(ip => {
      this.resolving = false;
      if (this.stopped || !ip || ip === currentHost || !isTailscaleIp(ip)) return;
      this.keep({...this.pairing, relay: `http://${ip}${portPart}`});
      this.attempt = 0;
      this.drops = 0;
      if (!this.socket && !this.claiming) {
        this.clearRetry();
        this.connect();
      }
    }, () => { this.resolving = false; });
  }

  private fail(message: string) {
    this.stopped = true;
    this.setState({kind: 'failed', message});
  }

  private receive(socket: WebSocketLike, data: unknown) {
    if (typeof data === 'string') { this.control(socket, data); return; }
    const frame = data instanceof ArrayBuffer ? new Uint8Array(data)
      : ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : null;
    if (!frame || !this.joined || frame.length < 1) return;
    try {
      this.binary(frame[0], frame.subarray(1));
    } catch {
      this.fault();
    }
  }

  /** The room's text frames. */
  private control(socket: WebSocketLike, text: string) {
    if (text === 'pong') { this.clearPong(); return; }
    let said: {type?: unknown; nonce?: unknown; peer?: unknown; here?: unknown};
    try { said = JSON.parse(text); } catch { return; }
    if (said.type === 'challenge' && typeof said.nonce === 'string' && !this.joined) {
      const proof = `umbratic-relay-v1\n${this.pairing.pairingId}\nphone\n${said.nonce}`;
      const signature = sign(fromBase64url(this.pairing.deviceKey)!, utf8(proof));
      try {
        socket.send(JSON.stringify({type: 'hello', signature: toBase64url(signature)}));
      } catch {
        this.dropLive();
      }
    } else if (said.type === 'joined') {
      this.clearJoinTimer();
      this.joined = true;
      this.joinedAt = this.timers.now();
      this.drops = 0;
      this.startPing(socket);
      if (said.peer === true) this.begin(socket);
      else this.away();
    } else if (said.type === 'peer' && this.joined) {
      if (said.here === true) this.begin(socket);
      else { this.end(); this.away(); }
    }
  }

  /** In the room without the computer, which may only be joining again itself: said once it has not for a while. */
  private away() {
    if (this.state.kind === 'offline' || this.awayTimer !== null) return;
    if (this.lostAt === null) this.lostAt = this.timers.now();
    this.setState({kind: 'connecting'});
    this.awayTimer = this.timers.set(() => { this.awayTimer = null; this.setState({kind: 'offline'}); }, OFFLINE_AFTER);
  }

  /** An attempt failed or the connection was lost: connecting again, and out of reach once that has taken too long. */
  private lost() {
    const now = this.timers.now();
    if (this.lostAt === null) this.lostAt = now;
    this.setState({kind: 'connecting', unreachable: now - this.lostAt >= GRACE});
  }

  /** The computer is here: a new session, all earlier keys dropped. */
  private begin(socket: WebSocketLike) {
    this.end();
    const psk = this.pairing.secret ? fromBase64url(this.pairing.secret) : null;
    const phrase = !!psk && !this.pairing.computerKey;
    const handshake = phrase
      ? initiatorPhrase({
          prologue: utf8(`umbratic-remote-v1\n${this.pairing.pairingId}`),
          s: fromBase64url(this.pairing.sessionKey)!,
          psk: psk!,
        })
      : initiator({
          prologue: utf8(`umbratic-remote-v1\n${this.pairing.pairingId}`),
          s: fromBase64url(this.pairing.sessionKey)!,
          rs: fromBase64url(this.pairing.computerKey!)!,
          psk,
        });
    this.session = {
      handshake, pairing: !!psk, phrase, assembler: new Assembler(MAX_FROM_COMPUTER),
      sendChain: Promise.resolve(), recvChain: Promise.resolve(), sendPending: 0, recvPending: 0,
    };
    this.setState({kind: 'connecting', unreachable: false});
    this.clearHandshakeTimer();
    this.handshakeTimer = this.timers.set(() => {
      if (this.socket !== socket || !this.session || this.session.send) return;
      // Relay pings still succeed while a peer ignores or drops our handshake, so recycle the room socket.
      this.leave(1000);
      this.lost();
      this.schedule(this.backoff());
    }, HANDSHAKE_WITHIN);
    const kind = phrase ? PHRASE_HELLO : psk ? PAIR_HELLO : SESSION_HELLO;
    const hello = this.options.kind === 'computer'
      ? {v: 1, name: this.options.name, batch: true, kind: 'computer'}
      : {v: 1, name: this.options.name, batch: true};
    if (!this.sendFrame(socket, kind, handshake.writeMessage(utf8(JSON.stringify(hello))))) {
      this.dropLive();
    }
  }

  private binary(kind: number, body: Uint8Array) {
    const session = this.session;
    if (kind === HELLO_ANSWER || kind === PHRASE_ANSWER) {
      if (!session || session.receive || (kind === PHRASE_ANSWER) !== session.phrase) throw new Error('An answer to no handshake.');
      const said = JSON.parse(fromUtf8(session.handshake.readMessage(body))) as {name?: unknown; version?: unknown; role?: unknown; dns?: unknown};
      let learnedKey = this.pairing.computerKey;
      if (session.phrase) {
        if (!session.handshake.remoteStatic || !this.socket) throw new Error('Missing computer key.');
        learnedKey = toBase64url(session.handshake.remoteStatic);
        if (!this.sendFrame(this.socket, PHRASE_FINISH, session.handshake.writeMessage(new Uint8Array(0)))) {
          this.dropLive();
          return;
        }
      }
      const {send, receive} = session.handshake.split();
      send.prepareSubtle();
      receive.prepareSubtle();
      session.send = send;
      session.receive = receive;
      const computer = {
        name: typeof said.name === 'string' ? said.name.slice(0, 60) : '',
        version: typeof said.version === 'string' ? said.version : '',
        ...(said.role === 'computer' ? {role: 'computer' as const} : null),
      };
      const dns = typeof said.dns === 'string' && said.dns.trim() ? said.dns.trim().toLowerCase() : undefined;
      if (
        session.pairing
        || this.pairing.computerName !== computer.name
        || this.pairing.computerKey !== learnedKey
        || (dns && this.pairing.computerDns !== dns)
      ) {
        // The computer took this device's key: the secret has done its work, and any learned key/DNS is persisted.
        this.keep({
          ...this.pairing,
          computerKey: learnedKey,
          secret: session.pairing ? null : this.pairing.secret,
          computerName: computer.name,
          ...(dns ? {computerDns: dns} : null),
        });
      }
      this.clearHandshakeTimer();
      this.faults = 0;
      this.lostAt = null;
      this.setState({kind: 'ready', computer, unreachable: false});
      for (const asked of this.queue.splice(0)) this.ask(asked);
      this.setStatus('open');
      return;
    }
    if (kind !== SEALED || !session) throw new Error('A frame out of place.');
    // Sent before the computer read this session's hello, for the one before.
    if (!session.receive) return;
    if (session.receive.hasSubtle && (session.recvPending > 0 || body.length >= SUBTLE_THRESHOLD)) {
      session.recvPending++;
      const opened = session.receive.decryptWithAdAsync(NO_AD, body);
      session.recvChain = session.recvChain.then(async () => {
        try {
          let plain: Uint8Array;
          try { plain = await opened; } catch {
            if (this.session === session) this.fault();
            return;
          }
          if (this.session !== session) return;
          try {
            const message = session.assembler.take(plain);
            if (message) this.deliver(JSON.parse(fromUtf8(message)));
          } catch {
            if (this.session === session) this.fault();
          }
        } finally {
          session.recvPending--;
        }
      });
      return;
    }
    const message = session.assembler.take(session.receive.decryptWithAd(NO_AD, body));
    if (message) this.deliver(JSON.parse(fromUtf8(message)));
  }

  private clearFlushTimer() {
    if (this.flushTimer !== null) this.timers.clear(this.flushTimer);
    this.flushTimer = null;
  }

  private flushEvents() {
    this.clearFlushTimer();
    if (!this.queuedEvents.length) return;
    const raw = this.queuedEvents.splice(0, this.queuedEvents.length);
    const batch = raw.length > 1 ? coalesceEvents(raw) : raw;
    for (let i = 0; i < batch.length; i++) {
      const {event, data} = batch[i];
      this.listeners.get(event)?.forEach(listener => (listener as (value: unknown) => void)(data));
    }
  }

  private resyncStream(channelId: string) {
    if (this.streamResyncing.has(channelId)) return;
    this.streamResyncing.add(channelId);
    this.call('streams.watch', {channelId, delta: true})
      .catch(() => undefined)
      .finally(() => { this.streamResyncing.delete(channelId); });
  }

  private deliver(frame: unknown) {
    if (!frame || typeof frame !== 'object') return;
    // Events the computer held back at its pace, sent as one message: each is taken as if it came alone.
    const batch = (frame as {batch?: unknown}).batch;
    if (Array.isArray(batch)) {
      for (const item of batch) {
        if (item && typeof item === 'object' && typeof (item as {event?: unknown}).event === 'string') this.deliver(item);
      }
      return;
    }
    const said = frame as {event?: unknown; data?: unknown; id?: unknown; ok?: unknown; result?: unknown; error?: unknown};
    if (typeof said.event === 'string') {
      if (said.event === 'behind') {
        this.queuedEvents.length = 0;
        this.clearFlushTimer();
        this.streams.reset();
        this.streamResyncing.clear();
        this.behindListeners.forEach(listener => listener());
        return;
      }
      let data: unknown = said.data;
      if (said.event === 'stream') {
        const rebuilt = this.streams.take(data);
        if (!rebuilt) return;
        if (!rebuilt.ok) { this.resyncStream(rebuilt.channelId); return; }
        data = rebuilt.event;
      }
      const set = this.listeners.get(said.event);
      if (!set || set.size === 0) return;
      this.queuedEvents.push({event: said.event, data});
      if (said.event === 'message' || said.event === 'messageremoved') {
        this.flushEvents();
      } else if (this.flushTimer === null) {
        this.flushTimer = this.timers.set(() => this.flushEvents(), EVENT_BATCH_MS);
      }
      return;
    }
    if (typeof said.id !== 'number') return;
    this.flushEvents();
    const waiting = this.pending.get(said.id);
    if (!waiting) return;
    this.pending.delete(said.id);
    if (said.ok === true) waiting.resolve(said.result);
    else waiting.reject(new Error(typeof said.error === 'string' ? said.error : 'The computer could not do that.'));
  }

  private sendFrame(socket: WebSocketLike, kind: number, body: Uint8Array): boolean {
    try {
      socket.send(concat(Uint8Array.of(kind), body).buffer as ArrayBuffer);
      return true;
    } catch {
      return false;
    }
  }

  /** A frame broke the rules: close with 1008 and join again; nothing after it is read. */
  private fault() {
    this.leave(1008);
    this.faults++;
    // Once at once; again and again without a session in between, as after a drop.
    if (this.faults === 1) this.connect();
    else this.schedule(this.backoff());
  }

  /** The session ends: what only asked is asked once more in the next, and whatever else waits on it fails, as the
   * computer may have done it already. */
  private end() {
    this.clearHandshakeTimer();
    if (this.awayTimer !== null) this.timers.clear(this.awayTimer);
    this.awayTimer = null;
    this.flushEvents();
    this.streams.reset();
    this.streamResyncing.clear();
    this.session = null;
    const waiting = Array.from(this.pending.values());
    this.pending.clear();
    for (const asked of waiting) {
      if (READS.has(asked.method) && !asked.again) this.queue.push({...asked, again: true});
      else asked.reject(new Error(UNREACHABLE));
    }
    if (this.status === 'open') this.setStatus('reconnecting');
  }

  /** Closes the socket from this end, without waiting for it to say so. */
  private leave(code: number) {
    const socket = this.socket;
    this.socket = null;
    this.left();
    this.clearJoinTimer();
    this.stopPing();
    this.end();
    if (!socket) return;
    socket.onmessage = null;
    socket.onclose = null;
    try { socket.close(code); } catch { try { socket.close(); } catch { /* Gone already. */ } }
  }

  /** Out of the room. After a connection that held, waits start from the shortest again; one that keeps dropping goes
   * on where it was. */
  private left() {
    if (this.joined && this.timers.now() - this.joinedAt >= STEADY_AFTER) this.attempt = 0;
    this.joined = false;
  }

  /** The room or the network closed the socket. */
  private closed(code: number, reason: string) {
    const wasJoined = this.joined;
    this.socket = null;
    this.left();
    this.clearJoinTimer();
    this.stopPing();
    this.end();
    if (code === 4401 || code === 4403) {
      this.stopped = true;
      if (code === 4403) this.options.onPairing(null);
      this.setState({kind: 'unpaired', unreachable: false});
    } else if (code === 4408 || code === 4409) {
      this.held = true;
      this.setState({kind: code === 4408 ? 'paused' : 'replaced', unreachable: false});
    } else if (code === 4429) {
      let until: number | null = null;
      try {
        const said = JSON.parse(reason) as {until?: unknown};
        if (typeof said.until === 'number' && Number.isFinite(said.until)) until = said.until;
      } catch { /* No time given. */ }
      this.setState({kind: 'limited', until, unreachable: false});
      const wait = until !== null ? until - this.timers.now() : -1;
      this.schedule(wait > 0 ? wait + Math.floor(this.jitter() * FIRST_DELAY) : this.backoff());
    } else {
      if (!wasJoined) this.drops++;
      this.lost();
      if (!wasJoined) this.tryResolveDns();
      this.schedule(this.backoff());
    }
  }

  // Timers.

  /** Half a second, then 1 s doubling to 15 s, with equal jitter: half the delay, plus up to as much again. */
  private backoff(): number {
    const delay = this.attempt === 0 ? QUICK_DELAY : Math.min(FIRST_DELAY * 2 ** (this.attempt - 1), LAST_DELAY);
    this.attempt = Math.min(this.attempt + 1, 16);
    return delay / 2 + Math.floor(this.jitter() * (delay / 2));
  }

  private schedule(ms: number) {
    this.clearRetry();
    if (this.stopped || !this.active) return;
    const due = this.timers.now() + ms;
    this.retry = this.timers.set(() => {
      this.retry = null;
      // What was lost before a sleep starts over after it.
      if (this.timers.now() - due > SLEPT) { this.attempt = 0; this.lostAt = this.timers.now(); }
      this.connect();
    }, ms);
  }

  private clearRetry() {
    if (this.retry !== null) this.timers.clear(this.retry);
    this.retry = null;
  }

  private clearJoinTimer() {
    if (this.joinTimer !== null) this.timers.clear(this.joinTimer);
    this.joinTimer = null;
  }

  private clearHandshakeTimer() {
    if (this.handshakeTimer !== null) this.timers.clear(this.handshakeTimer);
    this.handshakeTimer = null;
  }

  private startPing(socket: WebSocketLike) {
    this.stopPing();
    let due = this.timers.now() + PING_EVERY;
    const tick = () => {
      if (this.socket !== socket) return;
      this.probe(socket, this.timers.now() - due > SLEPT ? WAKE_PONG_WITHIN : PONG_WITHIN);
      due = this.timers.now() + PING_EVERY;
      this.ping = this.timers.set(tick, PING_EVERY);
    };
    this.ping = this.timers.set(tick, PING_EVERY);
  }

  private clearPong() {
    if (this.pong !== null) this.timers.clear(this.pong);
    this.pong = null;
    this.pongDue = 0;
  }

  private stopPing() {
    if (this.ping !== null) this.timers.clear(this.ping);
    this.ping = null;
    this.clearPong();
  }

  // What the interface hears.

  private keep(pairing: StoredPairing) {
    this.pairing = pairing;
    this.options.onPairing(pairing);
  }

  private setState(change: Partial<RemoteState> & {kind: RemoteKind}) {
    const next: RemoteState = {
      kind: change.kind,
      until: change.kind === 'limited' ? change.until ?? null : null,
      computer: change.computer !== undefined ? change.computer : this.state.computer ?? null,
      ...(change.message ? {message: change.message} : null),
      ...(change.unreachable ? {unreachable: true} : null),
      ...(change.retrying ? {retrying: true} : null),
    };
    this.state = next;
    if (next.kind !== 'ready' && (next.kind !== 'connecting' || next.unreachable)) this.refuseQueue();
    this.stateListeners.forEach(listener => listener(next));
  }

  private setStatus(status: EngineStatus) {
    if (status === this.status && status !== 'open') return;
    this.status = status;
    this.statusListeners.forEach(listener => listener(status));
  }
}
