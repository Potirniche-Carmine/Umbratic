/**
 * Ephemeral per-agent status notes, live streaming text, and local-model tok/s speeds, kept outside React state so
 * updates re-render only the line that shows them.
 */
const key = (channelId: string, handle: string) => `${channelId}\n${handle}`;

function createKeyedStore<T>() {
  const values = new Map<string, T>();
  const listeners = new Map<string, Set<() => void>>();
  const anyListeners = new Set<() => void>();

  const notify = (at: string) => {
    const scoped = listeners.get(at);
    if (scoped) for (const fn of scoped) fn();
    for (const fn of anyListeners) fn();
  };

  const subscribe = (channelId: string | null | undefined, handle: string, heard: () => void): (() => void) => {
    if (!channelId || !handle) return () => {};
    const at = key(channelId, handle);
    let set = listeners.get(at);
    if (!set) {
      set = new Set();
      listeners.set(at, set);
    }
    set.add(heard);
    return () => {
      set.delete(heard);
      if (set.size === 0) listeners.delete(at);
    };
  };

  const replaceChannel = (channelId: string, next: Map<string, T>) => {
    const prefix = `${channelId}\n`;
    const changed: string[] = [];
    for (const [at, prev] of values) {
      if (!at.startsWith(prefix)) continue;
      const val = next.get(at);
      if (val === undefined) {
        values.delete(at);
        changed.push(at);
      }
      else if (val !== prev) {
        values.set(at, val);
        changed.push(at);
      }
    }
    for (const [at, val] of next) {
      if (!values.has(at)) {
        values.set(at, val);
        changed.push(at);
      }
    }
    if (!changed.length) return;
    for (const at of changed) {
      const scoped = listeners.get(at);
      if (scoped) for (const fn of scoped) fn();
    }
    for (const fn of anyListeners) fn();
  };

  const set = (at: string, value: T | undefined) => {
    if (values.get(at) === value) return;
    if (value !== undefined) values.set(at, value);
    else values.delete(at);
    notify(at);
  };

  return {values, listeners, anyListeners, notify, set, subscribe, replaceChannel};
}

const noteStore = createKeyedStore<string>();
const streamStore = createKeyedStore<string>();
const speedStore = createKeyedStore<number>();

type Doing = {handle: string; working: boolean; note: string};

const pendingStreamKeys = new Set<string>();
let streamFlushScheduled = false;
let lastStreamFlushAt = 0;
const LONG_STREAM_CHARS = 600;
const LONG_STREAM_INTERVAL_MS = 90;

function scheduleStreamFlush() {
  if (streamFlushScheduled) return;
  streamFlushScheduled = true;
  let longest = 0;
  for (const at of pendingStreamKeys) longest = Math.max(longest, streamStore.values.get(at)?.length ?? 0);
  const run = () => {
    streamFlushScheduled = false;
    lastStreamFlushAt = Date.now();
    for (const at of pendingStreamKeys) {
      const scoped = streamStore.listeners.get(at);
      if (scoped) for (const fn of scoped) fn();
    }
    pendingStreamKeys.clear();
  };
  const wait = longest > LONG_STREAM_CHARS ? Math.max(0, LONG_STREAM_INTERVAL_MS - (Date.now() - lastStreamFlushAt)) : 0;
  if (wait > 16) setTimeout(run, wait);
  else if (typeof requestAnimationFrame === 'function') requestAnimationFrame(run);
  else setTimeout(run, 16);
}

/** Keeps what an agent is doing now. One that is not at work is doing nothing. */
export function tellNote(channelId: string, doing: Doing) {
  noteStore.set(key(channelId, doing.handle), doing.working && doing.note ? doing.note : undefined);
}

/** Keeps what every agent of a channel is doing, as the engine says it when the channel is opened. */
export function keepNotes(channelId: string, all: Doing[]) {
  const next = new Map<string, string>();
  for (const doing of all) if (doing.working && doing.note) next.set(key(channelId, doing.handle), doing.note);
  noteStore.replaceChannel(channelId, next);
}

/** What an agent is doing now, in its own words: empty while it is not at work, or has not said. */
export const noteOf = (channelId: string | null | undefined, handle: string): string =>
  (channelId && handle ? (noteStore.values.get(key(channelId, handle)) ?? '') : '');
/** Calls `heard` when any agent's note changes. Returns what stops it. */
export const listenNotes = (heard: () => void): (() => void) => {
  noteStore.anyListeners.add(heard);
  return () => { noteStore.anyListeners.delete(heard); };
};
/** Calls `heard` only when one specific `(channelId, handle)` agent's note changes. */
export const listenNote = (channelId: string | null | undefined, handle: string, heard: () => void) => noteStore.subscribe(channelId, handle, heard);

/** Updates the live streaming preview for one agent (`text = ''` clears it). */
export function tellStream(channelId: string, handle: string, text: string) {
  const at = key(channelId, handle);
  if ((streamStore.values.get(at) ?? '') === text) return;
  if (text) {
    streamStore.values.set(at, text);
    pendingStreamKeys.add(at);
    scheduleStreamFlush();
  } else {
    streamStore.values.delete(at);
    pendingStreamKeys.delete(at);
    streamStore.notify(at);
  }
}

/** Current live streaming response text for `(channelId, handle)`, or empty when none. */
export const streamOf = (channelId: string | null | undefined, handle: string): string =>
  (channelId && handle ? (streamStore.values.get(key(channelId, handle)) ?? '') : '');
/** Calls `heard` when one specific `(channelId, handle)` agent's live stream changes. */
export const listenStream = (channelId: string | null | undefined, handle: string, heard: () => void) => streamStore.subscribe(channelId, handle, heard);

export function tellSpeed(channelId: string, doing: {handle: string; working: boolean; speed?: number | null}) {
  speedStore.set(key(channelId, doing.handle), doing.working && typeof doing.speed === 'number' && doing.speed > 0 ? doing.speed : undefined);
}

export function keepSpeeds(channelId: string, all: {handle: string; working: boolean; speed?: number | null}[]) {
  const next = new Map<string, number>();
  for (const doing of all) {
    if (doing.working && typeof doing.speed === 'number' && doing.speed > 0) next.set(key(channelId, doing.handle), doing.speed);
  }
  speedStore.replaceChannel(channelId, next);
}

export const speedOf = (channelId: string | null | undefined, handle: string): number | undefined =>
  (channelId && handle ? speedStore.values.get(key(channelId, handle)) : undefined);
export const listenSpeed = (channelId: string | null | undefined, handle: string, heard: () => void) => speedStore.subscribe(channelId, handle, heard);
