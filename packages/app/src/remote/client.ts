/**
 * The phone's link to the engine on a computer, through the relay (`docs/remote.md`). It offers what `Engine` offers
 * (`EngineLink`), so the interface works the same over it: typed requests, the events the engine sends, `behind`, and
 * a status that is `open` while a session is up. What the relay says beyond that is in `state`.
 *
 * Claim the pairing once, join the room (challenge and hello), and every time both ends are there begin a Noise
 * session (`noise.ts`); every message then goes in sealed chunks (`chunks.ts`).
 */
import type {EngineLink, EngineStatus} from '../engine';
import {EventInbox, isFrame} from '../eventInbox';
import type {Methods} from '../protocol';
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

const isRec = (v: unknown): v is Record<string, unknown> => Boolean(v) && typeof v === 'object';
const key32 = (p: Record<string, unknown>, name: string): string | null =>
  typeof p[name] === 'string' && fromBase64url(p[name])?.length === 32 ? p[name] : null;
const parseJson = (text: string): Record<string, unknown> | null => {
  try {
    const v: unknown = JSON.parse(text);
    return isRec(v) ? v : null;
  } catch { return null; }
};
const str = (obj: Record<string, unknown> | null, key: string): string => (typeof obj?.[key] === 'string' ? obj[key] : '');

/** A kept pairing read back, or null when it is not one. */
export function readPairing(value: unknown): StoredPairing | null {
  if (!isRec(value)) return null;
  const {v, relay, pairingId, claimed, secret: rawSecret, computerKey: rawComputer, computerName, computerDns} = value;
  if (v !== 1 || typeof relay !== 'string' || typeof pairingId !== 'string' || typeof claimed !== 'boolean') return null;
  const secret = rawSecret === null ? null : key32(value, 'secret');
  const computerKey = rawComputer === null ? null : key32(value, 'computerKey');
  const deviceKey = key32(value, 'deviceKey');
  const sessionKey = key32(value, 'sessionKey');
  // A phrase pairing may have `computerKey: null` only while `secret` is still present before the first handshake.
  if ((rawSecret !== null && !secret) || (rawComputer !== null && !computerKey) || !deviceKey || !sessionKey || (!computerKey && !secret)) return null;
  if ((computerName !== undefined && typeof computerName !== 'string') || (computerDns !== undefined && typeof computerDns !== 'string')) return null;
  return {
    v: 1, relay, pairingId, computerKey, secret, deviceKey, sessionKey, claimed,
    ...(computerName ? {computerName} : null),
    ...(computerDns ? {computerDns} : null),
  };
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
  fetch?: (
    url: string,
    init: {method: string; headers: Record<string, string>; body: string; signal?: AbortSignal},
  ) => Promise<{ok: boolean; status: number; text(): Promise<string>}>;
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
/** Payloads below this byte count encrypt/decrypt faster synchronously in JS than hopping to WebCrypto's async pool. */
const SUBTLE_THRESHOLD = 8192;
const NO_AD = new Uint8Array(0);
/** Frame kinds, the first byte of every binary frame. */
const PAIR_HELLO = 1, SESSION_HELLO = 2, HELLO_ANSWER = 3, SEALED = 4, PHRASE_HELLO = 5, PHRASE_ANSWER = 6, PHRASE_FINISH = 7;

type Pending = {
  method: keyof Methods;
  params: unknown;
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  /** It was already asked a second time. */
  again?: boolean;
};

type SessionBase = {
  handshake: Handshake;
  pairing: boolean;
  phrase: boolean;
  assembler: Assembler;
  sendChain: Promise<void>;
  recvChain: Promise<void>;
  sendPending: number;
  recvPending: number;
};
type OpenSession = SessionBase & {send: CipherState; receive: CipherState};
type Pong = {timer: unknown; due: number};
type RoomBase = {socket: WebSocketLike; joinedAt: number; ping: unknown; pong: Pong | null};
type RoomPhase = (
  | {tag: 'joined'; awayTimer: unknown}
  | {tag: 'handshaking'; session: SessionBase; timer: unknown}
  | {tag: 'open'; session: OpenSession}
) & RoomBase;
type Phase =
  /** Between two of the others, or in the background (`active`). */
  | {tag: 'idle'}
  | {tag: 'claiming'; gen: number; at: number; timer: unknown; abort: AbortController | null}
  | {tag: 'dialing'; socket: WebSocketLike; at: number; timer: unknown}
  | RoomPhase
  | {tag: 'waiting'; timer: unknown}
  /** 4408 or 4409: joins again only on `resume`. */
  | {tag: 'held'; reason: 'paused' | 'replaced'}
  /** 4401 or 4403, or `close`: nothing joins again. */
  | {tag: 'refused'};

const defaultTimers: Timers = {
  set: (run, ms) => setTimeout(run, ms),
  clear: handle => { Reflect.apply(clearTimeout, undefined, [handle]); },
  now: () => Date.now(),
};

function defaultSocket(url: string): WebSocketLike {
  const ws = new WebSocket(url);
  const wrap: WebSocketLike = {
    get binaryType() { return ws.binaryType; },
    set binaryType(v: string) { if (v === 'arraybuffer' || v === 'blob') ws.binaryType = v; },
    get readyState() { return ws.readyState; },
    send: data => ws.send(data),
    close: (code, reason) => ws.close(code, reason),
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
  };
  ws.onopen = e => wrap.onopen?.(e);
  ws.onmessage = e => wrap.onmessage?.({data: e.data});
  ws.onclose = e => wrap.onclose?.({code: e.code, reason: e.reason});
  ws.onerror = e => wrap.onerror?.(e);
  return wrap;
}

const isRoom = (phase: Phase): phase is RoomPhase => phase.tag === 'joined' || phase.tag === 'handshaking' || phase.tag === 'open';
const phaseSocket = (phase: Phase): WebSocketLike | null => (phase.tag === 'dialing' || isRoom(phase) ? phase.socket : null);

function sendFrame(socket: WebSocketLike, kind: number, body: Uint8Array): boolean {
  try {
    const buf = concat(Uint8Array.of(kind), body);
    const ab = new ArrayBuffer(buf.byteLength);
    new Uint8Array(ab).set(buf);
    socket.send(ab);
    return true;
  } catch {
    return false;
  }
}

export class RemoteEngine implements EngineLink {
  status: EngineStatus = 'connecting';
  state: RemoteState = {kind: 'connecting', computer: null};
  private phase: Phase = {tag: 'idle'};
  private pairing: StoredPairing;
  private pending = new Map<number, Pending>();
  /** Asked while the connection was coming back: sent once it is, or refused once it is said not to be. */
  private queue: Pending[] = [];
  private next = 1;
  private statusListeners = new Set<(status: EngineStatus) => void>();
  private stateListeners = new Set<(state: RemoteState) => void>();
  private readonly inbox: EventInbox;
  readonly on: EventInbox['on'];
  readonly onBehind: EventInbox['onBehind'];
  private claimGen = 0;
  /** Since when there is no session; null while there is one. */
  private lostAt: number | null;
  private attempt = 0;
  private faults = 0;
  private drops = 0;
  private resolving = false;
  /** Whether the app is in front: in the background it stays out of the room, whatever else happens. */
  private active = true;
  private readonly timers: Timers;
  private readonly jitter: () => number;

  constructor(private options: RemoteOptions) {
    this.pairing = options.pairing;
    this.timers = options.timers ?? defaultTimers;
    this.inbox = new EventInbox(
      (run, ms) => {
        const timer = this.timers.set(run, ms);
        return () => this.timers.clear(timer);
      },
      channelId => this.call('streams.watch', {channelId, delta: true}),
    );
    this.on = this.inbox.on.bind(this.inbox);
    this.onBehind = this.inbox.onBehind.bind(this.inbox);
    this.jitter = options.jitter ?? Math.random;
    this.lostAt = this.timers.now();
    this.connect();
  }

  /** From one phase to the next: its timers stop, its session ends, and with `closeCode` its socket is closed from here. */
  private transition(next: Phase, closeCode?: number) {
    const prev = this.phase;
    this.phase = next;
    const prevSock = phaseSocket(prev);
    const sameSocket = prevSock !== null && prevSock === phaseSocket(next);
    if (prev.tag === 'claiming') {
      this.timers.clear(prev.timer);
      try { prev.abort?.abort(); } catch { /* empty */ }
    } else if (prev.tag === 'dialing' || prev.tag === 'handshaking' || prev.tag === 'waiting') {
      this.timers.clear(prev.timer);
    } else if (prev.tag === 'joined' && prev.awayTimer !== null) {
      this.timers.clear(prev.awayTimer);
    }
    if ((prev.tag === 'open' || prev.tag === 'handshaking') && next.tag !== 'open') this.endSession();
    if (!sameSocket && isRoom(prev)) {
      // After a connection that held, waits start from the shortest again; one that keeps dropping goes on where it was.
      if (this.timers.now() - prev.joinedAt >= STEADY_AFTER) this.attempt = 0;
      this.timers.clear(prev.ping);
      if (prev.pong) this.timers.clear(prev.pong.timer);
    }
    if (!sameSocket && prevSock && closeCode !== undefined) {
      prevSock.onmessage = null;
      prevSock.onclose = null;
      try { prevSock.close(closeCode); } catch { try { prevSock.close(); } catch { /* empty */ } }
    }
  }

  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> {
    // Using a paused link is the touch it waits for.
    if (this.phase.tag === 'held' && this.phase.reason === 'paused') this.resume();
    return new Promise((resolve, reject) => {
      const asked: Pending = {method, params, resolve: value => { Reflect.apply(resolve, undefined, [value]); }, reject};
      if (this.phase.tag === 'open') this.ask(this.phase, asked);
      else if (this.comingBack()) this.queue.push(asked);
      else reject(new Error(UNREACHABLE));
    });
  }

  private ask(open: Extract<Phase, {tag: 'open'}>, asked: Pending) {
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
    const {socket, session} = open;
    const chunks = chunksOf(message);
    if (session.send.hasSubtle && (session.sendPending > 0 || chunks.length > 1 || (chunks[0]?.length ?? 0) >= SUBTLE_THRESHOLD)) {
      session.sendPending++;
      const sealedChunks = chunks.map(chunk => session.send.encryptWithAdAsync(NO_AD, chunk));
      session.sendChain = session.sendChain.then(async () => {
        try {
          for (const promise of sealedChunks) {
            const sealed = await promise.catch(() => null);
            if (this.phase !== open) return;
            if (!sealed || !sendFrame(socket, SEALED, sealed)) { this.dropLive(); return; }
          }
        } finally { session.sendPending--; }
      });
      return;
    }
    for (const chunk of chunks) {
      if (!sendFrame(socket, SEALED, session.send.encryptWithAd(NO_AD, chunk))) { this.dropLive(); return; }
    }
  }

  /** Whether nothing joins again by itself. */
  private over(): boolean {
    return this.phase.tag === 'refused' || this.phase.tag === 'held';
  }

  /** Whether the connection is on its way and not yet given up on. */
  private comingBack(): boolean {
    return this.active && !this.over() && this.state.kind === 'connecting' && !this.state.unreachable;
  }

  private refuseQueue() {
    for (const asked of this.queue.splice(0)) asked.reject(new Error(UNREACHABLE));
  }

  onStatus(listener: (status: EngineStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => { this.statusListeners.delete(listener); };
  }

  onState(listener: (state: RemoteState) => void): () => void {
    this.stateListeners.add(listener);
    return () => { this.stateListeners.delete(listener); };
  }

  private limitedUntil(): number | null {
    const until = this.state.kind === 'limited' ? this.state.until : null;
    return until && until > this.timers.now() ? until : null;
  }

  /** The app came to the front (join again at once) or went to the background (leave the room). */
  setActive(active: boolean) {
    // Back before the room was left: the socket may have died meanwhile.
    if (active === this.active) { if (active) this.wake(); return; }
    this.active = active;
    if (!active) {
      if (!this.over()) this.transition({tag: 'idle'}, 1000);
      this.refuseQueue();
      return;
    }
    if (this.phase.tag === 'held' && this.phase.reason === 'paused') { this.resume(); return; }
    if (this.over()) return;
    const until = this.limitedUntil();
    if (until) { this.schedule(until - this.timers.now()); return; }
    this.attempt = 0;
    this.lostAt = this.timers.now();
    this.setState({kind: 'connecting'});
    this.connect();
  }

  /**
   * The person came back, the network did, or a desktop switched to this environment: goes on after a pause,
   * reconnects immediately if disconnected or hung before joining, retries a stalled handshake, or probes an open
   * socket.
   */
  wake() {
    const p = this.phase;
    if (!this.active) return;
    if (p.tag === 'held') { if (p.reason === 'paused') this.resume(); return; }
    if (p.tag === 'refused' || this.limitedUntil()) return;
    if (p.tag === 'idle' || p.tag === 'waiting') { this.attempt = 0; this.connect(); }
    else if (p.tag === 'claiming' || p.tag === 'dialing') {
      if (this.timers.now() - p.at >= FRESH) { this.attempt = 0; this.transition({tag: 'idle'}, 1000); this.connect(); }
    } else if (p.tag === 'handshaking') this.beginHandshake(p);
    else this.probe(p, WAKE_PONG_WITHIN);
  }

  /** The person touched to go on after a pause, or after this pairing joined from elsewhere. */
  resume() {
    if (this.phase.tag !== 'held') return;
    this.transition({tag: 'idle'});
    this.attempt = 0;
    this.lostAt = this.timers.now();
    this.setState({kind: 'connecting'});
    this.connect();
  }

  close() {
    this.inbox.forget();
    this.transition({tag: 'refused'}, 1000);
    this.refuseQueue();
  }

  /** Asks the room to answer within `ms`: a socket that does not is of no use, though it has not said so. */
  private probe(room: RoomPhase, ms: number) {
    if (room.socket.readyState !== 1) { this.dropLive(); return; }
    try { room.socket.send('ping'); } catch { this.dropLive(); return; }
    const deadline = this.timers.now() + ms;
    // Never stretch an already-shorter wake pong deadline when a periodic ping ticks right after wake().
    if (room.pong && room.pong.due <= deadline) return;
    if (room.pong) this.timers.clear(room.pong.timer);
    room.pong = {
      due: deadline,
      timer: this.timers.set(() => { if (phaseSocket(this.phase) === room.socket) this.dropLive(); }, ms),
    };
  }

  /** Drops an unresponsive or broken socket and schedules a reconnect. */
  private dropLive() {
    this.transition({tag: 'idle'}, 1000);
    this.lost();
    this.schedule(this.backoff());
  }

  private handleFailure() {
    this.drops++;
    this.lost();
    this.tryResolveDns();
    this.schedule(this.backoff());
  }

  /** Whether a claim or a socket is on its way or up: a listener told of a loss may have asked for it already. */
  private trying(): boolean {
    return this.phase.tag === 'claiming' || phaseSocket(this.phase) !== null;
  }

  private connect() {
    if (!this.active || this.over() || this.trying()) return;
    if (!this.pairing.claimed) { this.claim(); return; }
    const url = `${this.pairing.relay.replace(/^http/, 'ws')}/v1/rooms/${encodeURIComponent(this.pairing.pairingId)}?role=phone`;
    let socket: WebSocketLike;
    try { socket = (this.options.socket ?? defaultSocket)(url); } catch { this.handleFailure(); return; }
    socket.binaryType = 'arraybuffer';
    const timer = this.timers.set(() => {
      if (this.phase.tag !== 'dialing' || this.phase.socket !== socket) return;
      this.transition({tag: 'idle'}, 1000);
      this.handleFailure();
    }, JOIN_WITHIN);
    this.transition({tag: 'dialing', socket, at: this.timers.now(), timer});
    socket.onmessage = event => { if (phaseSocket(this.phase) === socket) this.receive(socket, event.data); };
    socket.onclose = event => { if (phaseSocket(this.phase) === socket) this.closed(event.code, event.reason ?? ''); };
    socket.onerror = () => { /* handled by onclose */ };
  }

  /** Claims the pairing with the relay, once, before the first join. */
  private claim() {
    const fetcher = this.options.fetch ?? globalThis.fetch;
    const secret = fromBase64url(this.pairing.secret ?? '');
    const deviceKey = fromBase64url(this.pairing.deviceKey);
    if (!secret || !deviceKey) { this.fail('This pairing has no secret to claim it with.'); return; }
    const gen = ++this.claimGen;
    const abort = typeof AbortController === 'function' ? new AbortController() : null;
    const onFailed = () => {
      if (this.phase.tag !== 'claiming' || this.phase.gen !== gen) return;
      this.transition({tag: 'idle'});
      this.handleFailure();
    };
    const timer = this.timers.set(onFailed, CLAIM_WITHIN);
    this.transition({tag: 'claiming', gen, at: this.timers.now(), timer, abort});
    const body = JSON.stringify({
      claim: toBase64url(claimOf(secret)),
      publicKey: toBase64url(devicePublic(deviceKey)),
      name: this.options.name.slice(0, 60),
    });
    const init = {method: 'POST', headers: {'content-type': 'application/json'}, body, ...(abort ? {signal: abort.signal} : null)};
    void fetcher(`${this.pairing.relay}/api/pairings/${encodeURIComponent(this.pairing.pairingId)}/claim`, init)
      .then(res => this.handleClaimResponse(gen, res), onFailed);
  }

  private async handleClaimResponse(gen: number, response: {ok: boolean; status: number; text(): Promise<string>}) {
    if (this.phase.tag !== 'claiming' || this.phase.gen !== gen) return;
    this.transition({tag: 'idle'});
    if (response.ok) { this.keep({...this.pairing, claimed: true}); this.connect(); return; }
    if (response.status >= 500 || response.status === 429) {
      this.setState({kind: 'connecting', retrying: true});
      this.schedule(this.backoff());
      return;
    }
    // No such pairing, or no longer: the computer made it too long ago, someone else used it, or it was replaced.
    if (response.status === 404 || response.status === 410) { this.fail(EXPIRED); return; }
    const parsed = parseJson(await response.text().catch(() => ''));
    const err = parsed && isRec(parsed.error) ? parsed.error : null;
    this.fail(str(err, 'message') || 'The relay refused this pairing.');
  }

  /** If a Tailscale computer's IP changed, re-resolve its stored MagicDNS name and reconnect immediately. */
  private tryResolveDns() {
    const {computerDns: dns, relay} = this.pairing;
    const resolveHost = this.options.resolveHost;
    if (!dns || !resolveHost || this.resolving || this.drops < 2 || !isTailscaleOrigin(relay)) return;
    const match = /^http:\/\/([^:/?#\s]+)(:\d{1,5})?$/i.exec(relay);
    if (!match) return;
    const [, currentHost, portPart = ''] = match;
    this.resolving = true;
    void resolveHost(dns).then(ip => {
      this.resolving = false;
      if (this.phase.tag === 'refused' || !ip || ip === currentHost || !isTailscaleIp(ip)) return;
      this.keep({...this.pairing, relay: `http://${ip}${portPart}`});
      this.attempt = 0;
      this.drops = 0;
      this.connect();
    }, () => { this.resolving = false; });
  }

  private fail(message: string) {
    this.transition({tag: 'refused'});
    this.setState({kind: 'failed', message});
  }

  private receive(socket: WebSocketLike, data: unknown) {
    if (typeof data === 'string') { this.control(socket, data); return; }
    const frame = data instanceof ArrayBuffer
      ? new Uint8Array(data)
      : ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : null;
    if (!frame || frame.length < 1 || this.phase.tag === 'dialing') return;
    try { this.binary(frame.at(0) ?? 0, frame.subarray(1)); } catch { this.fault(); }
  }

  private control(socket: WebSocketLike, text: string) {
    if (text === 'pong') {
      if (isRoom(this.phase) && this.phase.pong) {
        this.timers.clear(this.phase.pong.timer);
        this.phase.pong = null;
      }
      return;
    }
    const raw = parseJson(text);
    const type = str(raw, 'type');
    if (type === 'challenge' && this.phase.tag === 'dialing') {
      const nonce = str(raw, 'nonce');
      const deviceKey = fromBase64url(this.pairing.deviceKey);
      if (!nonce || !deviceKey) return;
      const sig = sign(deviceKey, utf8(`umbratic-relay-v1\n${this.pairing.pairingId}\nphone\n${nonce}`));
      try { socket.send(JSON.stringify({type: 'hello', signature: toBase64url(sig)})); } catch { this.dropLive(); }
    } else if (type === 'joined' && this.phase.tag === 'dialing') {
      this.drops = 0;
      const room = this.enterRoom(socket);
      if (raw?.peer === true) this.beginHandshake(room);
      else this.markAway(room);
    } else if (type === 'peer' && isRoom(this.phase)) {
      const room: RoomBase = {socket: this.phase.socket, joinedAt: this.phase.joinedAt, ping: this.phase.ping, pong: this.phase.pong};
      if (raw?.here === true) this.beginHandshake(room);
      else this.markAway(room);
    }
  }

  private enterRoom(socket: WebSocketLike): RoomBase {
    let due = this.timers.now() + PING_EVERY;
    const room: RoomBase = {socket, joinedAt: this.timers.now(), ping: null, pong: null};
    const tick = () => {
      if (!isRoom(this.phase) || this.phase.socket !== socket) return;
      this.probe(this.phase, this.timers.now() - due > SLEPT ? WAKE_PONG_WITHIN : PONG_WITHIN);
      due = this.timers.now() + PING_EVERY;
      this.phase.ping = this.timers.set(tick, PING_EVERY);
    };
    room.ping = this.timers.set(tick, PING_EVERY);
    return room;
  }

  /** In the room without the computer, which may only be joining again itself: said once it has not for a while. */
  private markAway(room: RoomBase) {
    if (this.phase.tag === 'joined' && (this.state.kind === 'offline' || this.phase.awayTimer !== null)) return;
    this.lostAt ??= this.timers.now();
    this.setState({kind: 'connecting'});
    const awayTimer = this.timers.set(() => {
      if (this.phase.tag === 'joined') this.phase.awayTimer = null;
      this.setState({kind: 'offline'});
    }, OFFLINE_AFTER);
    this.transition({tag: 'joined', ...room, awayTimer});
  }

  /** An attempt failed or the connection was lost: connecting again, and out of reach once that has taken too long. */
  private lost() {
    const now = this.timers.now();
    this.lostAt ??= now;
    this.setState({kind: 'connecting', unreachable: now - this.lostAt >= GRACE});
  }

  /** The computer is here: a new session, all earlier keys dropped. */
  private beginHandshake(room: RoomBase) {
    const psk = this.pairing.secret ? fromBase64url(this.pairing.secret) : null;
    const sessionKey = fromBase64url(this.pairing.sessionKey);
    const computerKey = this.pairing.computerKey ? fromBase64url(this.pairing.computerKey) : null;
    if (!sessionKey) { this.dropLive(); return; }
    const phrase = Boolean(psk) && !computerKey;
    const prologue = utf8(`umbratic-remote-v1\n${this.pairing.pairingId}`);
    const handshake = phrase && psk
      ? initiatorPhrase({prologue, s: sessionKey, psk})
      : computerKey ? initiator({prologue, s: sessionKey, rs: computerKey, psk}) : null;
    if (!handshake) { this.dropLive(); return; }
    const session: SessionBase = {
      handshake, pairing: Boolean(psk), phrase, assembler: new Assembler(MAX_FROM_COMPUTER),
      sendChain: Promise.resolve(), recvChain: Promise.resolve(), sendPending: 0, recvPending: 0,
    };
    // Relay pings still succeed while a peer ignores or drops our handshake, so recycle the room socket.
    const timer = this.timers.set(() => {
      if (this.phase.tag === 'handshaking' && this.phase.socket === room.socket) this.dropLive();
    }, HANDSHAKE_WITHIN);
    this.transition({tag: 'handshaking', ...room, session, timer});
    this.setState({kind: 'connecting', unreachable: false});
    const kind = phrase ? PHRASE_HELLO : psk ? PAIR_HELLO : SESSION_HELLO;
    const hello = this.options.kind === 'computer'
      ? {v: 1, name: this.options.name, batch: true, kind: 'computer'}
      : {v: 1, name: this.options.name, batch: true};
    if (!sendFrame(room.socket, kind, handshake.writeMessage(utf8(JSON.stringify(hello))))) this.dropLive();
  }

  private finishHandshake(hs: Extract<Phase, {tag: 'handshaking'}>, kind: number, body: Uint8Array) {
    const {session, socket} = hs;
    if ((kind === PHRASE_ANSWER) !== session.phrase) throw new Error('An answer to no handshake.');
    const info = parseJson(fromUtf8(session.handshake.readMessage(body)));
    const role = str(info, 'role');
    const dns = str(info, 'dns').trim().toLowerCase() || undefined;
    const computer = {
      name: str(info, 'name').slice(0, 60),
      version: str(info, 'version'),
      ...(role === 'computer' ? {role: 'computer' as const} : null),
    };
    let learnedKey = this.pairing.computerKey;
    if (session.phrase) {
      if (!session.handshake.remoteStatic) throw new Error('Missing computer key.');
      learnedKey = toBase64url(session.handshake.remoteStatic);
      if (!sendFrame(socket, PHRASE_FINISH, session.handshake.writeMessage(new Uint8Array(0)))) { this.dropLive(); return; }
    }
    const {send, receive} = session.handshake.split();
    send.prepareSubtle();
    receive.prepareSubtle();
    // The computer took this device's key: the secret has done its work, and any learned key/DNS is persisted.
    const updated: StoredPairing = {
      ...this.pairing,
      computerKey: learnedKey,
      secret: session.pairing ? null : this.pairing.secret,
      computerName: computer.name,
      ...(dns ? {computerDns: dns} : null),
    };
    if (
      session.pairing
      || updated.computerName !== this.pairing.computerName
      || updated.computerKey !== this.pairing.computerKey
      || updated.computerDns !== this.pairing.computerDns
    ) this.keep(updated);
    const openPhase: Extract<Phase, {tag: 'open'}> = {
      tag: 'open', socket, joinedAt: hs.joinedAt, ping: hs.ping, pong: hs.pong, session: {...session, send, receive},
    };
    this.transition(openPhase);
    this.faults = 0;
    this.lostAt = null;
    this.setState({kind: 'ready', computer, unreachable: false});
    for (const asked of this.queue.splice(0)) this.ask(openPhase, asked);
    this.setStatus('open');
  }

  private binary(kind: number, body: Uint8Array) {
    if (kind === HELLO_ANSWER || kind === PHRASE_ANSWER) {
      if (this.phase.tag !== 'handshaking') throw new Error('An answer to no handshake.');
      this.finishHandshake(this.phase, kind, body);
      return;
    }
    if (kind !== SEALED || (this.phase.tag !== 'open' && this.phase.tag !== 'handshaking')) throw new Error('A frame out of place.');
    // Sent before the computer read this session's hello, for the one before.
    if (this.phase.tag !== 'open') return;
    const open = this.phase;
    const {session} = open;
    if (session.receive.hasSubtle && (session.recvPending > 0 || body.length >= SUBTLE_THRESHOLD)) {
      session.recvPending++;
      const opened = session.receive.decryptWithAdAsync(NO_AD, body);
      session.recvChain = session.recvChain.then(async () => {
        try {
          const plain = await opened.catch(() => null);
          if (this.phase !== open) return;
          if (!plain) { this.fault(); return; }
          try {
            const msg = session.assembler.take(plain);
            if (msg) this.deliver(JSON.parse(fromUtf8(msg)));
          } catch { if (this.phase === open) this.fault(); }
        } finally { session.recvPending--; }
      });
      return;
    }
    const msg = session.assembler.take(session.receive.decryptWithAd(NO_AD, body));
    if (msg) this.deliver(JSON.parse(fromUtf8(msg)));
  }

  private deliver(frame: unknown) {
    if (!isRec(frame)) return;
    // Events the computer held back at its pace, sent as one message: each is taken as if it came alone.
    if (Array.isArray(frame.batch)) {
      for (const item of frame.batch) if (isFrame(item) && 'event' in item) this.inbox.take(item);
      return;
    }
    if (!isFrame(frame)) return;
    if ('event' in frame) { this.inbox.take(frame); return; }
    const waiting = this.pending.get(frame.id);
    if (!waiting) return;
    this.inbox.flush();
    this.pending.delete(frame.id);
    if (frame.ok) waiting.resolve(frame.result);
    else waiting.reject(new Error(frame.error || 'The computer could not do that.'));
  }

  /** A frame broke the rules: close with 1008 and join again; nothing after it is read. */
  private fault() {
    this.transition({tag: 'idle'}, 1008);
    this.faults++;
    // Once at once; again and again without a session in between, as after a drop.
    if (this.faults === 1) this.connect();
    else this.schedule(this.backoff());
  }

  /**
   * The session ends: what only asked is asked once more in the next, and whatever else waits on it fails, as the
   * computer may have done it already.
   */
  private endSession() {
    this.inbox.flush();
    this.inbox.forget();
    const waiting = Array.from(this.pending.values());
    this.pending.clear();
    for (const asked of waiting) {
      if (READS.has(asked.method) && !asked.again) this.queue.push({...asked, again: true});
      else asked.reject(new Error(UNREACHABLE));
    }
    if (this.status === 'open') this.setStatus('reconnecting');
  }

  private closed(code: number, reason: string) {
    const wasJoined = this.phase.tag !== 'dialing';
    if (code === 4401 || code === 4403) {
      this.transition({tag: 'refused'});
      if (code === 4403) this.options.onPairing(null);
      this.setState({kind: 'unpaired', unreachable: false});
      return;
    }
    if (code === 4408 || code === 4409) {
      const kind = code === 4408 ? 'paused' : 'replaced';
      this.transition({tag: 'held', reason: kind});
      this.setState({kind, unreachable: false});
      return;
    }
    this.transition({tag: 'idle'});
    if (code === 4429) {
      const rawUntil = parseJson(reason)?.until;
      const until = typeof rawUntil === 'number' && Number.isFinite(rawUntil) ? rawUntil : null;
      this.setState({kind: 'limited', until, unreachable: false});
      const wait = until !== null ? until - this.timers.now() : -1;
      this.schedule(wait > 0 ? wait + Math.floor(this.jitter() * FIRST_DELAY) : this.backoff());
      return;
    }
    if (!wasJoined) this.drops++;
    this.lost();
    if (!wasJoined) this.tryResolveDns();
    this.schedule(this.backoff());
  }

  /** Half a second, then 1 s doubling to 15 s, with equal jitter: half the delay, plus up to as much again. */
  private backoff(): number {
    const delay = this.attempt === 0 ? QUICK_DELAY : Math.min(FIRST_DELAY * 2 ** (this.attempt - 1), LAST_DELAY);
    this.attempt = Math.min(this.attempt + 1, 16);
    return delay / 2 + Math.floor(this.jitter() * (delay / 2));
  }

  private schedule(ms: number) {
    if (!this.active || this.over() || this.trying()) return;
    const due = this.timers.now() + ms;
    const timer = this.timers.set(() => {
      if (this.phase.tag !== 'waiting') return;
      // What was lost before a sleep starts over after it.
      if (this.timers.now() - due > SLEPT) { this.attempt = 0; this.lostAt = this.timers.now(); }
      this.connect();
    }, ms);
    this.transition({tag: 'waiting', timer});
  }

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
    for (const listener of this.stateListeners) listener(next);
  }

  private setStatus(status: EngineStatus) {
    if (status === this.status && status !== 'open') return;
    this.status = status;
    for (const listener of this.statusListeners) listener(status);
  }
}
