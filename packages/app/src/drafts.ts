/**
 * What the person has written to a channel and not sent: kept synchronously in memory for 0ms typing latency, and
 * persisted lazily to SQLite via a single coalesced debounce timer (plus immediate flushes on blur, channel switch,
 * or app quit) so typing never hammers the database.
 */
const SAVE_DEBOUNCE_MS = 600;

export type DraftSaver = (id: string, body: string) => Promise<unknown> | void;

const drafts = new Map<string, string>();
const persisted = new Map<string, string>();
const dirty = new Set<string>();
const listeners = new Set<() => void>();
let version = 0;
let saver: DraftSaver | null = null;
let saveTimer: ReturnType<typeof setTimeout> | null = null;

function notify() {
  version += 1;
  listeners.forEach(listener => listener());
}

function normalizedDraft(text: string): string {
  return text.trim() ? text : '';
}

function clearSaveTimer() {
  if (saveTimer !== null) {
    clearTimeout(saveTimer);
    saveTimer = null;
  }
}

function scheduleFlush(delayMs = SAVE_DEBOUNCE_MS) {
  if (!saver || dirty.size === 0) return;
  clearSaveTimer();
  saveTimer = setTimeout(() => {
    saveTimer = null;
    void flushDrafts();
  }, delayMs);
}

/** Registers the persistence callback (e.g. `channels.setDraft`) or clears it on teardown. */
export function configureDraftSaver(next: DraftSaver | null) {
  saver = next;
  if (!next) {
    clearSaveTimer();
  } else if (dirty.size > 0) {
    scheduleFlush();
  }
}

/** Hydrates drafts received in a snapshot without overwriting unsaved local edits, and prunes removed channels. */
export function hydrateDrafts(serverDrafts: Record<string, string> | undefined, liveIds: Set<string>) {
  let changed = false;
  for (const id of Array.from(drafts.keys())) {
    if (!liveIds.has(id)) {
      if (hasDraft(id)) changed = true;
      drafts.delete(id);
      persisted.delete(id);
      dirty.delete(id);
    }
  }
  for (const id of Array.from(persisted.keys())) {
    if (!liveIds.has(id)) persisted.delete(id);
  }
  for (const id of Array.from(dirty)) {
    if (!liveIds.has(id)) dirty.delete(id);
  }
  if (serverDrafts) {
    for (const id of liveIds) {
      const serverValue = normalizedDraft(serverDrafts[id] ?? '');
      if (dirty.has(id)) continue;
      if (serverValue) persisted.set(id, serverValue);
      else persisted.delete(id);
      const had = hasDraft(id);
      if (serverValue) drafts.set(id, serverValue);
      else drafts.delete(id);
      if (had !== hasDraft(id)) changed = true;
    }
  }
  if (changed) notify();
}

export function draftOf(id: string): string {
  return drafts.get(id) ?? '';
}

export function hasDraft(id: string): boolean {
  return !!drafts.get(id)?.trim();
}

export function keepDraft(id: string, text: string) {
  const had = hasDraft(id);
  if (text) drafts.set(id, text);
  else drafts.delete(id);

  const has = text.trim().length > 0;
  const normalized = has ? text : '';
  if (normalized === (persisted.get(id) ?? '')) {
    dirty.delete(id);
    if (dirty.size === 0) clearSaveTimer();
  } else {
    dirty.add(id);
    scheduleFlush();
  }

  if (had === has) return;
  notify();
}

/**
 * Clears a channel's draft locally right as its message is sent, without scheduling a redundant `setDraft` RPC
 * because `Store::post` clears the stored draft atomically alongside inserting the user message.
 */
export function markDraftCleared(id: string) {
  const had = hasDraft(id);
  drafts.delete(id);
  persisted.delete(id);
  dirty.delete(id);
  if (dirty.size === 0) clearSaveTimer();
  if (had) notify();
}

/** Immediately persists pending dirty drafts (for one channel or all), skipping unchanged values. */
export function flushDrafts(onlyId?: string): Promise<void> {
  if (!onlyId) clearSaveTimer();
  const activeSaver = saver;
  if (!activeSaver || dirty.size === 0) return Promise.resolve();
  const targets = onlyId ? (dirty.has(onlyId) ? [onlyId] : []) : Array.from(dirty);
  if (targets.length === 0) return Promise.resolve();

  const tasks: Promise<void>[] = [];
  for (const id of targets) {
    const normalized = normalizedDraft(draftOf(id));
    if (normalized === (persisted.get(id) ?? '')) {
      dirty.delete(id);
      continue;
    }
    dirty.delete(id);
    const savingValue = normalized;
    const task = Promise.resolve()
      .then(() => activeSaver(id, savingValue))
      .then(() => {
        if (savingValue) persisted.set(id, savingValue);
        else persisted.delete(id);
        if (normalizedDraft(draftOf(id)) !== savingValue) {
          dirty.add(id);
          scheduleFlush();
        }
      })
      .catch(() => {
        if (normalizedDraft(draftOf(id)) === savingValue) {
          dirty.add(id);
        }
      });
    tasks.push(task);
  }
  if (dirty.size === 0) clearSaveTimer();
  return Promise.all(tasks).then(() => undefined);
}

/** For `useSyncExternalStore`: told when a channel gains or loses its draft. */
export function subscribeDrafts(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function draftsVersion(): number {
  return version;
}
