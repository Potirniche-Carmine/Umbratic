import {link, type Link} from './link';
import type {Events, Methods, Response} from './protocol';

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
  close(): void;
}

/**
 * The one socket to the engine: typed requests, the events it pushes, and a reconnect with backoff when it drops.
 * Everything on it is sealed (`link.ts`): each connection opens with its own exchange, and the status is `open` only
 * once the engine has answered it. A request made while the socket is down fails at once; the interface asks again
 * for what it needs on reconnect, and again when the engine says it fell behind.
 */
export class Engine implements EngineLink {
  private socket: WebSocket | null = null;
  private seal: Link | null = null;
  private ready = false;
  private sendChain: Promise<void> = Promise.resolve();
  private recvChain: Promise<void> = Promise.resolve();
  private next = 1;
  private pending = new Map<number, Pending>();
  private listeners = new Map<keyof Events, Set<(data: never) => void>>();
  private statusListeners = new Set<(status: EngineStatus) => void>();
  private behindListeners = new Set<() => void>();
  private retry: ReturnType<typeof setTimeout> | null = null;
  private delay = 100;
  private closed = false;
  status: EngineStatus = 'connecting';

  constructor(private url: string, private key: string) {
    this.connect();
  }

  private setStatus(status: EngineStatus) {
    if (status === this.status && status !== 'open') return;
    this.status = status;
    this.statusListeners.forEach(listener => listener(status));
  }

  private connect() {
    let seal: Link;
    try { seal = link(this.key, {binary: true}); } catch { this.drop(null); return; }
    const socket = new WebSocket(this.url);
    socket.binaryType = 'arraybuffer';
    this.socket = socket;
    this.seal = seal;
    this.ready = false;
    this.sendChain = Promise.resolve();
    this.recvChain = Promise.resolve();
    let handshook = false;
    socket.onopen = () => { if (this.socket === socket) socket.send(seal.opening); };
    socket.onmessage = event => {
      if (this.socket !== socket) return;
      if (!handshook) {
        // The engine's answer to the opening. Anything else: this socket is of no use, try again as after a drop.
        const text = String(event.data);
        if (!seal.begin(text)) { socket.close(); this.drop(socket); return; }
        handshook = true;
        if (seal.hasSubtle) {
          this.recvChain = this.recvChain.then(() => seal.ready()).then(() => {
            if (this.socket !== socket) return;
            this.ready = true;
            this.delay = 100;
            this.setStatus('open');
          });
        } else {
          this.ready = true;
          this.delay = 100;
          this.setStatus('open');
        }
        return;
      }
      const raw = event.data instanceof ArrayBuffer
        ? new Uint8Array(event.data)
        : ArrayBuffer.isView(event.data)
          ? new Uint8Array(event.data.buffer, event.data.byteOffset, event.data.byteLength)
          : String(event.data);
      if (seal.hasSubtle) {
        const opened = seal.openAsync(raw);
        this.recvChain = this.recvChain.then(async () => {
          if (this.socket !== socket) return;
          let frame: Frame;
          try { frame = await opened as Frame; } catch { socket.close(); this.drop(socket); return; }
          this.receive(frame);
        });
        return;
      }
      let frame: Frame;
      try {
        frame = (typeof raw === 'string' ? seal.open(raw) : seal.openBytes(raw)) as Frame;
      } catch {
        socket.close();
        this.drop(socket);
        return;
      }
      this.receive(frame);
    };
    socket.onclose = () => this.drop(socket);
  }

  /** The socket ended or proved useless: fail what waits on it and try again a little later. */
  private drop(socket: WebSocket | null) {
    if (socket && this.socket !== socket) return;
    this.socket = null;
    this.seal = null;
    this.ready = false;
    this.pending.forEach(item => item.reject(new Error('The engine is not reachable.')));
    this.pending.clear();
    if (this.closed) return;
    this.setStatus(this.status === 'connecting' ? 'connecting' : 'reconnecting');
    if (this.retry) clearTimeout(this.retry);
    this.retry = setTimeout(() => { this.retry = null; this.connect(); }, this.delay);
    this.delay = Math.min(this.delay * 2, 8000);
  }

  private receive(frame: Frame) {
    if (!frame || typeof frame !== 'object') return;
    if ('event' in frame) {
      if (frame.event === 'behind') { this.behindListeners.forEach(listener => listener()); return; }
      this.listeners.get(frame.event)?.forEach(listener => (listener as (data: unknown) => void)(frame.data));
      return;
    }
    const waiting = this.pending.get(frame.id);
    if (!waiting) return;
    this.pending.delete(frame.id);
    if (frame.ok) waiting.resolve(frame.result); else waiting.reject(new Error(frame.error));
  }

  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> {
    const socket = this.socket, seal = this.seal;
    if (!socket || !seal || !this.ready || socket.readyState !== WebSocket.OPEN) return Promise.reject(new Error('The engine is not reachable.'));
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, {resolve: resolve as (value: unknown) => void, reject});
      if (seal.hasSubtle) {
        const sealed = seal.sealAsync({id, method, params});
        this.sendChain = this.sendChain.then(async () => {
          if (this.socket !== socket || socket.readyState !== WebSocket.OPEN) return;
          try {
            socket.send(await sealed);
          } catch {
            socket.close();
            this.drop(socket);
          }
        });
      } else {
        socket.send(seal.binary ? seal.sealBytes({id, method, params}) : seal.seal({id, method, params}));
      }
    });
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
    if (this.retry) clearTimeout(this.retry);
    const socket = this.socket;
    this.socket = null;
    socket?.close();
  }
}
