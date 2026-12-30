/**
 * What each agent says it is doing right now, in the words its CLI gives: "Thinking", "Running npm test", or what the
 * agent itself called the command it runs. Kept apart from the app's state, so that a new note draws again only the
 * line that shows it.
 */
const notes = new Map<string, string>();
const listeners = new Set<() => void>();
const keyListeners = new Map<string, Set<() => void>>();
const key = (channelId: string, handle: string) => `${channelId}\n${handle}`;

type Doing = {handle: string; working: boolean; note: string};

function toldKey(at: string) {
  const scoped = keyListeners.get(at);
  if (scoped) for (const listener of scoped) listener();
  for (const listener of listeners) listener();
}

const pendingStreamKeys = new Set<string>();
let streamFlushScheduled = false;
let lastStreamFlushAt = 0;
const LONG_STREAM_CHARS = 600;
const LONG_STREAM_INTERVAL_MS = 90;

function scheduleStreamFlush() {
  if (streamFlushScheduled) return;
  streamFlushScheduled = true;
  let longest = 0;
  for (const at of pendingStreamKeys) {
    const len = streams.get(at)?.length ?? 0;
    if (len > longest) longest = len;
  }
  const run = () => {
    streamFlushScheduled = false;
    lastStreamFlushAt = Date.now();
    if (!pendingStreamKeys.size) return;
    for (const at of pendingStreamKeys) {
      const scoped = streamListeners.get(at);
      if (scoped) for (const listener of scoped) listener();
    }
    pendingStreamKeys.clear();
  };
  const wait = longest > LONG_STREAM_CHARS ? Math.max(0, LONG_STREAM_INTERVAL_MS - (Date.now() - lastStreamFlushAt)) : 0;
  if (wait > 16) {
    setTimeout(run, wait);
  } else if (typeof requestAnimationFrame === 'function') {
    requestAnimationFrame(run);
  } else {
    setTimeout(run, 16);
  }
}

/** Keeps what an agent is doing now. One that is not at work is doing nothing. */
export function tellNote(channelId: string, doing: Doing) {
  const at = key(channelId, doing.handle);
  const note = doing.working ? doing.note : '';
  if ((notes.get(at) ?? '') === note) return;
  if (note) notes.set(at, note);
  else notes.delete(at);
  toldKey(at);
}

/** Keeps what every agent of a channel is doing, as the engine says it when the channel is opened. */
export function keepNotes(channelId: string, all: Doing[]) {
  const prefix = `${channelId}\n`;
  const next = new Map<string, string>();
  for (let i = 0; i < all.length; i++) {
    const doing = all[i];
    if (doing.working && doing.note) next.set(key(channelId, doing.handle), doing.note);
  }
  const changed: string[] = [];
  for (const [at, prev] of notes) {
    if (!at.startsWith(prefix)) continue;
    if (!next.has(at)) {
      notes.delete(at);
      changed.push(at);
    } else if (next.get(at) !== prev) {
      notes.set(at, next.get(at)!);
      changed.push(at);
    }
  }
  for (const [at, val] of next) {
    if (!notes.has(at)) {
      notes.set(at, val);
      changed.push(at);
    }
  }
  if (!changed.length) return;
  for (let i = 0; i < changed.length; i++) {
    const scoped = keyListeners.get(changed[i]);
    if (scoped) for (const listener of scoped) listener();
  }
  for (const listener of listeners) listener();
}

/** What an agent is doing now, in its own words: empty while it is not at work, or has not said. */
export function noteOf(channelId: string | null | undefined, handle: string): string {
  return channelId && handle ? notes.get(key(channelId, handle)) ?? '' : '';
}

/** Calls `heard` when any agent's note changes. Returns what stops it. */
export function listenNotes(heard: () => void): () => void {
  listeners.add(heard);
  return () => { listeners.delete(heard); };
}

/** Calls `heard` only when one specific `(channelId, handle)` agent's note changes. */
export function listenNote(channelId: string | null | undefined, handle: string, heard: () => void): () => void {
  if (!channelId || !handle) return () => {};
  const at = key(channelId, handle);
  let set = keyListeners.get(at);
  if (!set) { set = new Set(); keyListeners.set(at, set); }
  set.add(heard);
  return () => {
    set.delete(heard);
    if (set.size === 0) keyListeners.delete(at);
  };
}

/** Ephemeral live streaming response text per `(channelId, handle)`, kept outside React state like `notes`. */
const streams = new Map<string, string>();
const streamListeners = new Map<string, Set<() => void>>();

/** Updates the live streaming preview for one agent (`text = ''` clears it). */
export function tellStream(channelId: string, handle: string, text: string) {
  const at = key(channelId, handle);
  if ((streams.get(at) ?? '') === text) return;
  if (text) {
    streams.set(at, text);
    pendingStreamKeys.add(at);
    scheduleStreamFlush();
  } else {
    streams.delete(at);
    pendingStreamKeys.delete(at);
    const scoped = streamListeners.get(at);
    if (scoped) for (const listener of scoped) listener();
  }
}

/** Current live streaming response text for `(channelId, handle)`, or empty when none. */
export function streamOf(channelId: string | null | undefined, handle: string): string {
  return channelId && handle ? streams.get(key(channelId, handle)) ?? '' : '';
}

/** Calls `heard` when one specific `(channelId, handle)` agent's live stream changes. */
export function listenStream(channelId: string | null | undefined, handle: string, heard: () => void): () => void {
  if (!channelId || !handle) return () => {};
  const at = key(channelId, handle);
  let set = streamListeners.get(at);
  if (!set) { set = new Set(); streamListeners.set(at, set); }
  set.add(heard);
  return () => {
    set.delete(heard);
    if (set.size === 0) streamListeners.delete(at);
  };
}

/** Live local-model generation speed (`tok/s`) per `(channelId, handle)`, kept outside React state so 1 Hz speed ticks
 * only re-render the header displaying that agent instead of the whole app tree. */
const speeds = new Map<string, number>();
const speedListeners = new Map<string, Set<() => void>>();

function notifySpeed(at: string) {
  const scoped = speedListeners.get(at);
  if (scoped) for (const listener of scoped) listener();
}

export function tellSpeed(channelId: string, doing: {handle: string; working: boolean; speed?: number | null}) {
  const at = key(channelId, doing.handle);
  const next = doing.working && typeof doing.speed === 'number' && doing.speed > 0 ? doing.speed : undefined;
  if (speeds.get(at) === next) return;
  if (next !== undefined) speeds.set(at, next);
  else speeds.delete(at);
  notifySpeed(at);
}

export function keepSpeeds(channelId: string, all: {handle: string; working: boolean; speed?: number | null}[]) {
  const prefix = `${channelId}\n`;
  const next = new Map<string, number>();
  for (let i = 0; i < all.length; i++) {
    const doing = all[i];
    if (doing.working && typeof doing.speed === 'number' && doing.speed > 0) next.set(key(channelId, doing.handle), doing.speed);
  }
  for (const [at, prev] of speeds) {
    if (!at.startsWith(prefix)) continue;
    const val = next.get(at);
    if (val === undefined) {
      speeds.delete(at);
      notifySpeed(at);
    } else if (val !== prev) {
      speeds.set(at, val);
      notifySpeed(at);
    }
  }
  for (const [at, val] of next) {
    if (!speeds.has(at)) {
      speeds.set(at, val);
      notifySpeed(at);
    }
  }
}

export function speedOf(channelId: string | null | undefined, handle: string): number | undefined {
  return channelId && handle ? speeds.get(key(channelId, handle)) : undefined;
}

export function listenSpeed(channelId: string | null | undefined, handle: string, heard: () => void): () => void {
  if (!channelId || !handle) return () => {};
  const at = key(channelId, handle);
  let set = speedListeners.get(at);
  if (!set) { set = new Set(); speedListeners.set(at, set); }
  set.add(heard);
  return () => {
    set.delete(heard);
    if (set.size === 0) speedListeners.delete(at);
  };
}
