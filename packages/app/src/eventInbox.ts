import type {Events, Response} from './protocol';
import {StreamTexts, type StreamWire} from './streamText';

type Name = keyof Events;
type Told<E extends Name> = {[K in E]: {event: K; data: Events[K]}}[E];
/** What an engine says unasked. `behind`: it dropped some of it for this window. */
export type Pushed = Told<Exclude<Name, 'stream'>> | {event: 'stream'; data: StreamWire} | {event: 'behind'};

/** Whether what a link read is a frame of the protocol: an answer or something pushed. */
export function isFrame(read: unknown): read is Response | Pushed {
  if (typeof read !== 'object' || read === null) return false;
  return 'event' in read ? typeof read.event === 'string' : 'id' in read && typeof read.id === 'number';
}

type Listeners = {[E in Name]?: Set<(data: Events[E]) => void>};
/** Runs something later, unless what it returns is called first. */
type Later = (run: () => void, ms: number) => () => void;

const BATCH_MS = 16;
/** Of these only the newest in a batch is told, of those with the same key. */
const LATEST: {[E in Name]?: (data: Events[E]) => string} = {
  snapshot: () => '',
  stream: ({channelId, handle}) => `${channelId}\0${handle}`,
  context: ({channelId}) => channelId,
  activity: ({channelId, handle}) => `${channelId}\0${handle}`,
  channel: ({id}) => id,
};

/**
 * The events of one link to an engine, told to who listens within a frame of each other, so that React draws them at
 * once. A new or removed message is told at once, and so is everything before it.
 */
export class EventInbox {
  private listeners: Listeners = {};
  private behind = new Set<() => void>();
  private batch = new Map<unknown, () => void>();
  private cancel: (() => void) | null = null;
  private streams = new StreamTexts();
  private resyncing = new Set<string>();

  /** `resync` asks for a chat's streams whole again, after part of one was missed. */
  constructor(private later: Later, private resync: (channelId: string) => Promise<unknown>) {}

  on<E extends Name>(event: E, listener: (data: Events[E]) => void): () => void {
    const set: Set<(data: Events[E]) => void> = this.listeners[event] ?? new Set();
    this.listeners = {...this.listeners, [event]: set};
    set.add(listener);
    return () => { set.delete(listener); };
  }

  onBehind(listener: () => void): () => void {
    this.behind.add(listener);
    return () => { this.behind.delete(listener); };
  }

  take(pushed: Pushed) {
    if (pushed.event === 'behind') {
      this.forget();
      this.behind.forEach(listener => listener());
    } else if (pushed.event === 'stream') {
      const data = this.streams.take(pushed.data);
      if (data) this.tell({event: 'stream', data}); else this.missed(pushed.data.channelId);
    } else this.tell(pushed);
  }

  /** Tells what waits, now. */
  flush() {
    this.cancel?.();
    this.cancel = null;
    const batch = [...this.batch.values()];
    this.batch.clear();
    batch.forEach(tell => tell());
  }

  /** Drops what waits: the link is another one, or everything is asked for again. */
  forget() {
    this.batch.clear();
    this.flush();
    this.streams.reset();
    this.resyncing.clear();
  }

  private tell<E extends Name>({event, data}: Told<E>) {
    const set = this.listeners[event];
    if (!set?.size) return;
    const same = LATEST[event]?.(data);
    const key = same === undefined ? Symbol(event) : `${event}\0${same}`;
    // Taken out first, for the place of the newest.
    this.batch.delete(key);
    this.batch.set(key, () => set.forEach(listener => listener(data)));
    if (event === 'message' || event === 'messageremoved') this.flush();
    else this.cancel ??= this.later(() => this.flush(), BATCH_MS);
  }

  private missed(channelId: string) {
    if (this.resyncing.has(channelId)) return;
    this.resyncing.add(channelId);
    void this.resync(channelId).catch(() => undefined).finally(() => { this.resyncing.delete(channelId); });
  }
}
