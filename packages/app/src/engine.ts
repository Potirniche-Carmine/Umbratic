import {EventInbox, isFrame, type Pushed} from './eventInbox';
import {link, written} from './link';
import type {Events, Methods, Response} from './protocol';

export type EngineStatus = 'connecting' | 'open' | 'reconnecting';

type Pending = {resolve: (value: never) => void; reject: (error: Error) => void};
type Timer = ReturnType<typeof setTimeout>;

/** What the interface needs of a link to an engine: this computer's (`Engine`) or one reached through the relay
 * (`remote/client.ts`). */
export interface EngineLink {
  readonly status: EngineStatus;
  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']>;
  on<E extends keyof Events>(event: E, listener: (data: Events[E]) => void): () => void;
  onBehind(listener: () => void): () => void;
  onStatus(listener: (status: EngineStatus) => void): () => void;
  /** Direct authenticated HTTP URL for a kept image on loopback / SSH-tunneled engines, or null if unsupported. */
  mediaUrl?(path: string, maxPx?: number): string | null;
  /** Direct authenticated HTTP URL for an artifact preview image on loopback / SSH-tunneled engines, or null if unsupported. */
  previewUrl?(path: string, dark: boolean, version?: number | string): string | null;
  close(): void;
}

export type EngineOptions = {
  /** Restrict server-pushed events on this socket to the listed event names (omitted = all events). */
  events?: readonly string[];
  /** How long a connection may take to be answered, for tests. */
  answerWithinMs?: number;
};

const FIRST_DELAY_MS = 100;
const LONGEST_DELAY_MS = 8000;
const UNREACHABLE = 'The engine is not reachable.';
/** The longest a connection may take to be answered. A tunnel to a computer that went away takes the connection and
 * never answers it: without a limit the link would wait on it for good. */
const ANSWER_WITHIN_MS = 10_000;

/**
 * The one socket to the engine: typed requests, the events it pushes, and a reconnect with backoff when it drops.
 * Each connection opens with an exchange in which both ends prove they hold this launch's key (`link.ts`), and the
 * status is `open` only once the engine has. A request made while the socket is down fails at once; the interface asks again
 * for what it needs on reconnect, and again when the engine says it fell behind.
 */
export class Engine implements EngineLink {
  private socket: WebSocket | null = null;
  private mediaToken = '';
  private ready = false;
  private next = 1;
  private pending = new Map<number, Pending>();
  private statusListeners = new Set<(status: EngineStatus) => void>();
  private inbox = new EventInbox((run, ms) => {
    const timer = setTimeout(run, ms);
    return () => clearTimeout(timer);
  }, channelId => this.call('streams.watch', {channelId, delta: true}));
  readonly on = this.inbox.on.bind(this.inbox);
  readonly onBehind = this.inbox.onBehind.bind(this.inbox);
  private retry: Timer | null = null;
  private waiting: Timer | null = null;
  private delay = FIRST_DELAY_MS;
  private closed = false;
  private readonly mediaBase: string | null;
  private readonly previewBase: string | null;
  status: EngineStatus = 'connecting';

  constructor(private url: string, private key: string, private options?: EngineOptions) {
    this.mediaBase = httpBaseOf(url, '/media');
    this.previewBase = httpBaseOf(url, '/preview');
    this.connect();
  }

  mediaUrl(path: string, maxPx?: number): string | null {
    if (!this.ready || !this.mediaBase) return null;
    const size = maxPx && maxPx > 0 ? `&w=${Math.round(maxPx)}` : '';
    return `${this.mediaBase}?p=${encodeURIComponent(path)}&t=${this.mediaToken}${size}`;
  }

  previewUrl(path: string, dark: boolean, version?: number | string): string | null {
    if (!this.ready || !this.previewBase) return null;
    const ver = version !== undefined ? `&v=${encodeURIComponent(String(version))}` : '';
    return `${this.previewBase}?p=${encodeURIComponent(path)}&d=${dark ? '1' : '0'}${ver}&t=${this.mediaToken}`;
  }

  private setStatus(status: EngineStatus) {
    if (status === this.status && status !== 'open') return;
    this.status = status;
    this.statusListeners.forEach(listener => listener(status));
  }

  private connect() {
    let opened: ReturnType<typeof link>;
    try { opened = link(this.key, this.options?.events ? {events: this.options.events} : undefined); } catch { this.drop(null); return; }
    const socket = new WebSocket(this.url);
    this.socket = socket;
    this.mediaToken = opened.mediaToken;
    this.ready = false;
    this.inbox.forget();
    this.stopWaiting();
    this.waiting = setTimeout(() => {
      this.waiting = null;
      if (this.socket !== socket || this.ready) return;
      this.drop(socket);
      socket.close();
    }, this.options?.answerWithinMs ?? ANSWER_WITHIN_MS);
    socket.onopen = () => {
      if (this.socket !== socket) return;
      try {
        socket.send(opened.opening);
      } catch {
        socket.close();
        this.drop(socket);
      }
    };
    socket.onmessage = event => {
      if (this.socket !== socket) return;
      const text = String(event.data);
      if (!this.ready) {
        // The engine's answer to the opening. Anything else: this socket is of no use, try again as after a drop.
        const proof = opened.begin(text);
        if (proof === null) { socket.close(); this.drop(socket); return; }
        socket.send(proof);
        this.stopWaiting();
        this.ready = true;
        this.delay = FIRST_DELAY_MS;
        this.setStatus('open');
        return;
      }
      let frame: unknown;
      try { frame = JSON.parse(text); } catch { socket.close(); this.drop(socket); return; }
      if (isFrame(frame)) this.receive(frame);
    };
    socket.onclose = () => this.drop(socket);
  }

  private stopWaiting() {
    if (this.waiting !== null) clearTimeout(this.waiting);
    this.waiting = null;
  }

  /** The socket ended or proved useless: fail what waits on it and try again a little later. */
  private drop(socket: WebSocket | null) {
    if (socket && this.socket !== socket) return;
    this.socket = null;
    this.ready = false;
    this.stopWaiting();
    this.inbox.flush();
    this.inbox.forget();
    this.pending.forEach(item => item.reject(new Error(UNREACHABLE)));
    this.pending.clear();
    if (this.closed) return;
    this.setStatus(this.status === 'connecting' ? 'connecting' : 'reconnecting');
    if (this.retry) clearTimeout(this.retry);
    this.retry = setTimeout(() => { this.retry = null; this.connect(); }, this.delay);
    this.delay = Math.min(this.delay * 2, LONGEST_DELAY_MS);
  }

  private receive(frame: Response | Pushed) {
    if ('event' in frame) { this.inbox.take(frame); return; }
    // First what came before, so that an answer is never read against older state.
    this.inbox.flush();
    const waiting = this.pending.get(frame.id);
    this.pending.delete(frame.id);
    if (frame.ok) waiting?.resolve(frame.result); else waiting?.reject(new Error(frame.error));
  }

  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> {
    const socket = this.socket;
    if (!socket || !this.ready || socket.readyState !== WebSocket.OPEN) return Promise.reject(new Error(UNREACHABLE));
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, {resolve, reject});
      try {
        socket.send(written({id, method, params}));
      } catch {
        socket.close();
        this.drop(socket);
      }
    });
  }

  /** Reconnects immediately when waiting in backoff (e.g. after sleep or network return). */
  wake() {
    if (this.closed || this.socket || this.retry === null) return;
    clearTimeout(this.retry);
    this.retry = null;
    this.delay = FIRST_DELAY_MS;
    this.connect();
  }

  onStatus(listener: (status: EngineStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => { this.statusListeners.delete(listener); };
  }

  close() {
    this.closed = true;
    this.inbox.forget();
    if (this.retry) clearTimeout(this.retry);
    this.stopWaiting();
    const socket = this.socket;
    this.socket = null;
    socket?.close();
  }
}

function httpBaseOf(wsUrl: string, suffix: string): string | null {
  if (/^wss?:\/\//i.test(wsUrl)) {
    const http = wsUrl.replace(/^ws/i, 'http');
    const clean = http.split(/[?#]/)[0];
    if (clean.endsWith('/ws')) return `${clean.slice(0, -3)}${suffix}`;
  }
  return null;
}
