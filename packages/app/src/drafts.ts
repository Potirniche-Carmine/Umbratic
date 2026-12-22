/**
 * What the person has written to a channel and not sent: kept synchronously in memory for 0ms typing latency, and
 * persisted lazily to SQLite via a single coalesced debounce timer (plus immediate flushes on blur, channel switch,
 * or app quit) so typing never hammers the database. The images pasted or attached to it are kept beside the text
 * the same way: in memory for an instant return to the channel, saved shortly after each change, and fetched from
 * the engine only when a channel the snapshot says has some is opened again after a restart.
 */
import type {ImageAttachment} from './protocol';

const SAVE_DEBOUNCE_MS = 600;
/** Several pictures pasted at once are saved together. */
const IMAGE_SAVE_DEBOUNCE_MS = 150;

export type DraftSaver = (id: string, body: string) => Promise<unknown> | void;
/** Saves (`channels.setDraftImages`) and loads (`channels.draftImages`) a channel's unsent images. */
export type DraftImageStore = {
  save: (id: string, images: ImageAttachment[]) => Promise<unknown> | void;
  load: (id: string) => Promise<ImageAttachment[]>;
};

const drafts = new Map<string, string>();
const heights = new Map<string, number>();
const persisted = new Map<string, string>();
const dirty = new Set<string>();
/** How many saves and sends of a channel's text the engine has not answered yet: until it has, a snapshot may still
 * hold the text from before. */
const underWay = new Map<string, number>();
const listeners = new Set<() => void>();
let version = 0;
let saver: DraftSaver | null = null;
let saveTimer: ReturnType<typeof setTimeout> | null = null;

const NO_IMAGES: ImageAttachment[] = [];
/** The images of the channels whose images are known here (set locally or loaded); absent: not known yet. */
const images = new Map<string, ImageAttachment[]>();
/** Channels the engine says have saved images (the snapshot's `draftImages`). */
const storedImages = new Set<string>();
/** Channels whose images changed here and are not saved yet, or are being saved. */
const imagesDirty = new Set<string>();
const imagesSaving = new Set<string>();
const imageLoads = new Map<string, Promise<ImageAttachment[]>>();
let imageStore: DraftImageStore | null = null;
let imageTimer: ReturnType<typeof setTimeout> | null = null;

function notify() {
  version += 1;
  listeners.forEach(listener => listener());
}

function begin(id: string) {
  underWay.set(id, (underWay.get(id) ?? 0) + 1);
}

function end(id: string) {
  const left = (underWay.get(id) ?? 1) - 1;
  if (left > 0) underWay.set(id, left);
  else underWay.delete(id);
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

function clearImageTimer() {
  if (imageTimer !== null) {
    clearTimeout(imageTimer);
    imageTimer = null;
  }
}

function scheduleImageFlush() {
  if (!imageStore || imagesDirty.size === 0) return;
  clearImageTimer();
  imageTimer = setTimeout(() => {
    imageTimer = null;
    void flushDraftImages();
  }, IMAGE_SAVE_DEBOUNCE_MS);
}

function sameImages(a: ImageAttachment[], b: ImageAttachment[]): boolean {
  return a.length === b.length && a.every((image, index) => image.uri === b[index].uri && image.mediaType === b[index].mediaType);
}

function hasImages(id: string): boolean {
  const known = images.get(id);
  return known ? known.length > 0 : storedImages.has(id);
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

/** Registers how unsent images are saved and loaded, or clears it on teardown. */
export function configureDraftImageStore(next: DraftImageStore | null) {
  imageStore = next;
  imageLoads.clear();
  if (!next) clearImageTimer();
  else scheduleImageFlush();
}

/** Hydrates drafts received in a snapshot without overwriting unsaved local edits, and prunes removed channels. */
export function hydrateDrafts(serverDrafts: Record<string, string> | undefined, liveIds: Set<string>) {
  let changed = false;
  for (const id of Array.from(drafts.keys())) {
    if (!liveIds.has(id)) {
      if (hasDraft(id)) changed = true;
      drafts.delete(id);
      heights.delete(id);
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
      if (dirty.has(id) || underWay.has(id)) continue;
      if (serverValue) persisted.set(id, serverValue);
      else persisted.delete(id);
      const had = hasDraft(id);
      if (serverValue) drafts.set(id, serverValue);
      else {
        drafts.delete(id);
        heights.delete(id);
      }
      if (had !== hasDraft(id)) changed = true;
    }
  }
  if (changed) notify();
}

/**
 * Takes the snapshot's `draftImages` (an older engine sends none): which channels have saved images. Images changed
 * here and not saved yet stay as they are; a channel the engine no longer lists has none.
 */
export function hydrateDraftImages(serverIds: string[] | undefined, liveIds: Set<string>) {
  const before = new Map(Array.from(liveIds, id => [id, hasDraft(id)]));
  let changed = false;
  for (const id of Array.from(images.keys())) {
    if (!liveIds.has(id)) {
      if (images.get(id)!.length) changed = true;
      images.delete(id);
      imagesDirty.delete(id);
    }
  }
  storedImages.clear();
  for (const id of serverIds ?? []) if (liveIds.has(id)) storedImages.add(id);
  for (const id of liveIds) {
    if (imagesDirty.has(id) || imagesSaving.has(id) || underWay.has(id)) continue;
    const known = images.get(id);
    if (!known) continue;
    // Posted or cleared elsewhere: none. Saved and not known to be the same here: fetched again when it is opened.
    if (!storedImages.has(id)) { if (known.length) images.set(id, NO_IMAGES); }
    else if (!known.length) images.delete(id);
  }
  for (const [id, had] of before) if (had !== hasDraft(id)) changed = true;
  if (changed) notify();
}

/**
 * Whether what an effect saw is still the open channel's: a channel switch hydrates the next channel's draft before
 * the effects of the last render run, so an effect holding the previous channel's text or pictures must not save them.
 */
export function stillCurrent<T>(activeId: string | null, id: string, current: T, seen: T): boolean {
  return activeId === id && current === seen;
}

export function draftOf(id: string): string {
  return drafts.get(id) ?? '';
}

/** The last measured height (in points/px) of a channel's message box while it holds a draft. */
export function draftHeightOf(id: string): number | undefined {
  return heights.get(id);
}

/** Remembers (or clears) a channel's measured message-box height so returning to it does not jump. */
export function keepDraftHeight(id: string, height: number | undefined) {
  if (height === undefined || !(height > 0)) heights.delete(id);
  else heights.set(id, height);
}

/** The images of a channel's draft known here: none while they are still to be loaded (see `loadDraftImages`). */
export function draftImagesOf(id: string): ImageAttachment[] {
  return images.get(id) ?? NO_IMAGES;
}

/** Text or images. */
export function hasDraft(id: string): boolean {
  return !!drafts.get(id)?.trim() || hasImages(id);
}

export function keepDraft(id: string, text: string) {
  const had = hasDraft(id);
  if (text) drafts.set(id, text);
  else {
    drafts.delete(id);
    heights.delete(id);
  }

  const normalized = normalizedDraft(text);
  if (normalized === (persisted.get(id) ?? '')) {
    dirty.delete(id);
    if (dirty.size === 0) clearSaveTimer();
  } else {
    dirty.add(id);
    scheduleFlush();
  }

  if (had !== hasDraft(id)) notify();
}

/** The images of a channel's draft changed: kept at once, saved shortly after (several at once in one save). */
export function keepDraftImages(id: string, next: ImageAttachment[]) {
  const known = images.get(id);
  // A box opening empty on a channel whose pictures are still to be loaded leaves them be.
  if (known ? sameImages(known, next) : !next.length) return;
  const had = hasDraft(id);
  images.set(id, next.length ? next.slice() : NO_IMAGES);
  imagesDirty.add(id);
  scheduleImageFlush();
  if (had !== hasDraft(id)) notify();
}

/**
 * A channel's saved images, for a message box opening on it: at once when they are known here, from the engine when
 * the snapshot says it has some, and none otherwise.
 */
export function loadDraftImages(id: string): Promise<ImageAttachment[]> {
  const known = images.get(id);
  if (known) return Promise.resolve(known);
  if (!storedImages.has(id) || !imageStore) return Promise.resolve(NO_IMAGES);
  const pending = imageLoads.get(id);
  if (pending) return pending;
  const load = imageStore.load(id)
    .then(list => {
      imageLoads.delete(id);
      // Changed here while it loaded: what is here wins.
      const now = images.get(id);
      if (now) return now;
      const had = hasDraft(id);
      images.set(id, list.length ? list : NO_IMAGES);
      if (had !== hasDraft(id)) notify();
      return images.get(id)!;
    }, () => {
      imageLoads.delete(id);
      return images.get(id) ?? NO_IMAGES;
    });
  imageLoads.set(id, load);
  return load;
}

/**
 * Clears a channel's draft locally right as its message is sent, without scheduling a redundant `setDraft` RPC
 * because `Store::post` clears the stored draft (and its images) atomically alongside inserting the user message.
 */
export function markDraftCleared(id: string) {
  const had = hasDraft(id);
  drafts.delete(id);
  heights.delete(id);
  persisted.delete(id);
  dirty.delete(id);
  if (dirty.size === 0) clearSaveTimer();
  images.set(id, NO_IMAGES);
  imagesDirty.delete(id);
  storedImages.delete(id);
  if (imagesDirty.size === 0) clearImageTimer();
  if (had) notify();
}

/**
 * Clears a channel's draft and sends it with `send`, which says whether the engine took it. What it did not take goes
 * back in the draft, before anything written since. Returns whether it was taken.
 */
export async function sendDraft(id: string, text: string, pictures: ImageAttachment[], send: () => Promise<boolean>): Promise<boolean> {
  markDraftCleared(id);
  begin(id);
  let taken = false;
  try { taken = await send(); } catch { /* Not taken. */ } finally { end(id); }
  if (taken) return true;
  const since = draftOf(id);
  keepDraft(id, text.trim() && since.trim() ? `${text}\n${since}` : text.trim() ? text : since);
  keepDraftImages(id, [...pictures, ...draftImagesOf(id)]);
  return false;
}

/** Immediately saves images changed here (for one channel or all). */
export function flushDraftImages(onlyId?: string): Promise<void> {
  if (!onlyId) clearImageTimer();
  const store = imageStore;
  if (!store || imagesDirty.size === 0) return Promise.resolve();
  const targets = onlyId ? (imagesDirty.has(onlyId) ? [onlyId] : []) : Array.from(imagesDirty);
  const tasks = targets.map(id => {
    imagesDirty.delete(id);
    imagesSaving.add(id);
    const saving = draftImagesOf(id);
    return Promise.resolve()
      .then(() => store.save(id, saving))
      .then(() => {
        if (saving.length) storedImages.add(id);
        else storedImages.delete(id);
      })
      .catch(() => {
        if (draftImagesOf(id) === saving) imagesDirty.add(id);
      })
      .finally(() => { imagesSaving.delete(id); });
  });
  if (imagesDirty.size === 0) clearImageTimer();
  return Promise.all(tasks).then(() => undefined);
}

/** Immediately persists pending dirty drafts, text and images (for one channel or all), skipping unchanged values. */
export function flushDrafts(onlyId?: string): Promise<void> {
  const pictures = flushDraftImages(onlyId);
  if (!onlyId) clearSaveTimer();
  const activeSaver = saver;
  if (!activeSaver || dirty.size === 0) return pictures;
  const targets = onlyId ? (dirty.has(onlyId) ? [onlyId] : []) : Array.from(dirty);
  if (targets.length === 0) return pictures;

  const tasks: Promise<void>[] = [pictures];
  for (const id of targets) {
    const normalized = normalizedDraft(draftOf(id));
    if (normalized === (persisted.get(id) ?? '')) {
      dirty.delete(id);
      continue;
    }
    dirty.delete(id);
    begin(id);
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
      })
      .finally(() => end(id));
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
