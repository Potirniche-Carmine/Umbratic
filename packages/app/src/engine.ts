import {link, written} from './link';
import type {Events, Methods, Response} from './protocol';
import {StreamTexts} from './streamText';

export type EngineStatus = 'connecting' | 'open' | 'reconnecting';

type Pending = {resolve: (value: unknown) => void; reject: (error: Error) => void};
type Listener<E extends keyof Events> = (data: Events[E]) => void;
type Frame = Response | {event: keyof Events | 'behind'; data: unknown};

/** What the interface needs of a link to an engine: this computer's (`Engine`) or one reached through the relay
 * (`remote/client.ts`). */
export interface EngineLink {
  readonly status: EngineStatus;
  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']>;
  on<E extends keyof Events>(event: E, listener: Listener<E>): () => void;
  onBehind(listener: () => void): () => void;
  onStatus(listener: (status: EngineStatus) => void): () => void;
  /** Direct authenticated HTTP URL for a kept image on loopback / SSH-tunneled engines, or null if unsupported. */
  mediaUrl?(path: string, maxPx?: number): string | null;
  /** Direct authenticated HTTP URL for an artifact preview image on loopback / SSH-tunneled engines, or null if unsupported. */
  previewUrl?(path: string, dark: boolean, version?: number | string): string | null;
  close(): void;
}

/**
 * The one socket to the engine: typed requests, the events it pushes, and a reconnect with backoff when it drops.
 * Each connection opens with an exchange in which both ends prove they hold this launch's key (`link.ts`), and the
 * status is `open` only once the engine has. A request made while the socket is down fails at once; the interface asks again
 * for what it needs on reconnect, and again when the engine says it fell behind.
 */
export type EngineOptions = {
  /** Restrict server-pushed events on this socket to the listed event names (omitted = all events). */
  events?: readonly string[];
  /** How long a connection may take to be answered, for tests. */
  answerWithinMs?: number;
};

export const EVENT_BATCH_MS = 16;
/** The longest a connection may take to be answered. A tunnel to a computer that went away takes the connection and
 * never answers it: without a limit the link would wait on it for good. */
const ANSWER_WITHIN_MS = 10_000;

export class Engine implements EngineLink {
  private socket: WebSocket | null = null;
  private mediaToken = '';
  private ready = false;
  private next = 1;
  private pending = new Map<number, Pending>();
  private listeners = new Map<keyof Events, Set<(data: never) => void>>();
  private statusListeners = new Set<(status: EngineStatus) => void>();
  private behindListeners = new Set<() => void>();
  private queuedEvents: {event: keyof Events; data: unknown}[] = [];
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private streams = new StreamTexts();
  private streamResyncing = new Set<string>();
  private retry: ReturnType<typeof setTimeout> | null = null;
  private waiting: ReturnType<typeof setTimeout> | null = null;
  private delay = 100;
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
    this.streams.reset();
    this.streamResyncing.clear();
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
        this.delay = 100;
        this.setStatus('open');
        return;
      }
      let frame: Frame;
      try { frame = JSON.parse(text) as Frame; } catch { socket.close(); this.drop(socket); return; }
      this.receive(frame);
    };
    socket.onclose = () => this.drop(socket);
  }

  private stopWaiting() {
    if (this.waiting !== null) clearTimeout(this.waiting);
    this.waiting = null;
  }

  private flushEvents() {
    if (this.flushTimer !== null) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }
    if (!this.queuedEvents.length) return;
    const raw = this.queuedEvents.splice(0, this.queuedEvents.length);
    const batch = raw.length > 1 ? coalesceEvents(raw) : raw;
    for (let i = 0; i < batch.length; i++) {
      const {event, data} = batch[i];
      this.listeners.get(event)?.forEach(listener => (listener as (value: unknown) => void)(data));
    }
  }

  /** The socket ended or proved useless: fail what waits on it and try again a little later. */
  private drop(socket: WebSocket | null) {
    if (socket && this.socket !== socket) return;
    this.socket = null;
    this.ready = false;
    this.stopWaiting();
    this.flushEvents();
    this.streams.reset();
    this.streamResyncing.clear();
    this.pending.forEach(item => item.reject(new Error('The engine is not reachable.')));
    this.pending.clear();
    if (this.closed) return;
    this.setStatus(this.status === 'connecting' ? 'connecting' : 'reconnecting');
    if (this.retry) clearTimeout(this.retry);
    this.retry = setTimeout(() => { this.retry = null; this.connect(); }, this.delay);
    this.delay = Math.min(this.delay * 2, 8000);
  }

  private resyncStream(channelId: string) {
    if (this.streamResyncing.has(channelId)) return;
    this.streamResyncing.add(channelId);
    this.call('streams.watch', {channelId, delta: true})
      .catch(() => undefined)
      .finally(() => { this.streamResyncing.delete(channelId); });
  }

  private receive(frame: Frame) {
    if (!frame || typeof frame !== 'object') return;
    if ('event' in frame) {
      if (frame.event === 'behind') {
        this.queuedEvents.length = 0;
        if (this.flushTimer !== null) { clearTimeout(this.flushTimer); this.flushTimer = null; }
        this.streams.reset();
        this.streamResyncing.clear();
        this.behindListeners.forEach(listener => listener());
        return;
      }
      let data: unknown = frame.data;
      if (frame.event === 'stream') {
        const rebuilt = this.streams.take(data);
        if (!rebuilt) return;
        if (!rebuilt.ok) { this.resyncStream(rebuilt.channelId); return; }
        data = rebuilt.event;
      }
      const set = this.listeners.get(frame.event);
      if (!set || set.size === 0) return;
      // Deliver new/removed messages immediately (0ms delay) so replies and their image prefetches start at once;
      // coalesce high-frequency events (steps, streams, context ticks) within one frame so React batches them.
      this.queuedEvents.push({event: frame.event, data});
      if (frame.event === 'message' || frame.event === 'messageremoved') {
        this.flushEvents();
      } else if (this.flushTimer === null) {
        this.flushTimer = setTimeout(() => this.flushEvents(), EVENT_BATCH_MS);
      }
      return;
    }
    // Flush queued events first so an RPC answer never observes state older than an event that preceded it on the wire.
    this.flushEvents();
    const waiting = this.pending.get(frame.id);
    if (!waiting) return;
    this.pending.delete(frame.id);
    if (frame.ok) waiting.resolve(frame.result); else waiting.reject(new Error(frame.error));
  }

  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> {
    const socket = this.socket;
    if (!socket || !this.ready || socket.readyState !== WebSocket.OPEN) return Promise.reject(new Error('The engine is not reachable.'));
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, {resolve: resolve as (value: unknown) => void, reject});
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
    this.delay = 100;
    this.connect();
  }

  on<E extends keyof Events>(event: E, listener: Listener<E>): () => void {
    let set = this.listeners.get(event);
    if (!set) { set = new Set(); this.listeners.set(event, set); }
    const added = listener as (data: never) => void;
    set.add(added);
    return () => { set.delete(added); };
  }

  /** The engine dropped events for this window: whatever is on screen has to be asked for again. */
  onBehind(listener: () => void): () => void {
    this.behindListeners.add(listener);
    return () => { this.behindListeners.delete(listener); };
  }

  onStatus(listener: (status: EngineStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => { this.statusListeners.delete(listener); };
  }

  close() {
    this.closed = true;
    if (this.flushTimer !== null) { clearTimeout(this.flushTimer); this.flushTimer = null; }
    this.queuedEvents.length = 0;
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

/** Keeps only the newest event for purely latest-state event kinds (`snapshot`, `stream`, `context`, `activity`, `channel`)
 * within one batch, preserving relative order of all other events. */
export function coalesceEvents<E extends string = keyof Events>(events: {event: E; data: unknown}[]): {event: E; data: unknown}[] {
  const latest = new Map<string, number>();
  const keys: (string | null)[] = new Array(events.length);
  for (let i = 0; i < events.length; i++) {
    const {event, data} = events[i];
    let key: string | null = null;
    if (event === 'snapshot') {
      key = 'snapshot';
    } else if (event === 'stream' && data && typeof data === 'object') {
      const item = data as {channelId?: unknown; handle?: unknown};
      if (typeof item.channelId === 'string' && typeof item.handle === 'string') key = `stream\0${item.channelId}\0${item.handle}`;
    } else if (event === 'context' && data && typeof data === 'object') {
      const item = data as {channelId?: unknown};
      if (typeof item.channelId === 'string') key = `context\0${item.channelId}`;
    } else if (event === 'activity' && data && typeof data === 'object') {
      const item = data as {channelId?: unknown; handle?: unknown};
      if (typeof item.channelId === 'string' && typeof item.handle === 'string') key = `activity\0${item.channelId}\0${item.handle}`;
    } else if (event === 'channel' && data && typeof data === 'object') {
      const item = data as {id?: unknown};
      if (typeof item.id === 'string') key = `channel\0${item.id}`;
    }
    keys[i] = key;
    if (key !== null) latest.set(key, i);
  }
  if (latest.size === 0) return events;
  const out: {event: E; data: unknown}[] = [];
  for (let i = 0; i < events.length; i++) {
    const key = keys[i];
    if (key === null || latest.get(key) === i) out.push(events[i]);
  }
  return out;
}
