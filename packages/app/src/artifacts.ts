// What the Artifacts page works out, without any view: one list from a project's artifacts or a Claude account's.
import type {Artifact, ClaudeArtifact, ClaudeArtifacts, FileView, ProviderId} from './protocol';

/** One row: a project's own has `artifact`, one of the Claude account `url` and `version`. */
export type ArtifactItem = {
  key: string; title: string; at: number; page: boolean; provider: ProviderId | null; kind?: string;
  artifact?: Artifact; url?: string; version?: string;
};

/** The Claude account is asked again when it was last asked longer ago than this. */
export const STALE_AFTER = 10 * 60_000;

export function stale(list: ClaudeArtifacts, now: number): boolean {
  return list.at === null || now - list.at > STALE_AFTER;
}

export function newestFirst(list: (Artifact | ClaudeArtifact)[]): ArtifactItem[] {
  return list.map((item): ArtifactItem => ('url' in item
    ? {key: item.url, title: item.title, at: Date.parse(item.updatedAt) || 0, page: item.page, provider: null, url: item.url, version: item.updatedAt, kind: item.kind}
    : {key: item.id, title: item.title, at: item.updatedAt, page: true, provider: item.provider, artifact: item}))
    .sort((a, b) => b.at - a.at);
}

/** An artifact's file under its title: where it is kept says nothing to the person. */
export function pageOf(file: FileView, title: string): FileView {
  const extension = /\.[a-z0-9]+$/i.exec(file.name)?.[0] ?? '';
  const name = `${title}${extension}`;
  return {...file, name, relativePath: name};
}

const CARD_LEAST = 250;
export const CARD_GAP = 20;

/** How many cards stand beside each other in `width`, and how wide each is. */
export function cardGrid(width: number): {columns: number; card: number} {
  const columns = Math.max(1, Math.floor((width + CARD_GAP) / (CARD_LEAST + CARD_GAP)));
  return {columns, card: Math.floor((width - CARD_GAP * (columns - 1)) / columns)};
}

function isArtifact(item: unknown): item is Artifact {
  return !!item && typeof item === 'object' && 'id' in item && 'projectId' in item && 'channelId' in item
    && 'title' in item && 'path' in item && 'updatedAt' in item && 'createdAt' in item;
}

/** Whether `next` lists what `last` did: a list asked again changes nothing on screen then. */
export function sameList(last: unknown, next: unknown): boolean {
  if (last === next) return true;
  if (Array.isArray(last) && Array.isArray(next)) {
    if (last.length !== next.length) return false;
    if (last.length === 0) return true;
    if (isArtifact(last[0]) && isArtifact(next[0])) {
      for (let i = 0; i < last.length; i++) {
        const a = last[i], b = next[i];
        if (!isArtifact(a) || !isArtifact(b)) return JSON.stringify(last) === JSON.stringify(next);
        if (a.id !== b.id || a.projectId !== b.projectId || a.channelId !== b.channelId
          || a.title !== b.title || a.path !== b.path || a.provider !== b.provider
          || a.createdAt !== b.createdAt || a.updatedAt !== b.updatedAt) {
          return false;
        }
      }
      return true;
    }
  }
  return JSON.stringify(last) === JSON.stringify(next);
}

const MOST_ARTIFACT_FILES = 16;

/** Bounded LRU cache of loaded artifact `FileView` payloads with deduplicated in-flight reads. */
export class ArtifactFileCache {
  private kept = new Map<string, FileView>();
  private inFlight = new Map<string, Promise<FileView>>();

  get(key: string): FileView | undefined {
    const hit = this.kept.get(key);
    if (!hit) return undefined;
    this.kept.delete(key);
    this.kept.set(key, hit);
    return hit;
  }

  load(key: string, ask: () => Promise<FileView>): Promise<FileView> {
    const hit = this.get(key);
    if (hit !== undefined) return Promise.resolve(hit);
    const pending = this.inFlight.get(key);
    if (pending) return pending;
    const promise = ask().then(file => {
      this.kept.delete(key);
      this.kept.set(key, file);
      if (this.kept.size > MOST_ARTIFACT_FILES) {
        const oldest = this.kept.keys().next().value;
        if (oldest !== undefined) this.kept.delete(oldest);
      }
      return file;
    }).finally(() => {
      this.inFlight.delete(key);
    });
    this.inFlight.set(key, promise);
    return promise;
  }

  prefetch(key: string, ask: () => Promise<FileView>): void {
    if (this.kept.has(key) || this.inFlight.has(key)) return;
    void this.load(key, ask).catch(() => undefined);
  }
}

const MOST_PREVIEWS = 160;
const AT_ONCE = 6;

/**
 * The pictures of artifacts, asked for once each and a few at a time in the order they are wanted, and kept while the
 * app is open: a page that was seen before is there at once. Null is one that has none.
 */
export class Previews {
  private kept = new Map<string, string | null>();
  private asked = new Map<string, Promise<string | null>>();
  private waiting: (() => void)[] = [];
  private running = 0;

  get(key: string): string | null | undefined {
    return this.kept.get(key);
  }

  load(key: string, ask: () => Promise<string | null>): Promise<string | null> {
    const kept = this.kept.get(key);
    if (kept !== undefined) return Promise.resolve(kept);
    const under = this.asked.get(key);
    if (under) return under;
    const made = this.turn().then(ask).then(picture => {
      this.kept.set(key, picture);
      if (this.kept.size > MOST_PREVIEWS) this.kept.delete(this.kept.keys().next().value!);
      return picture;
    }, () => null).finally(() => {
      this.asked.delete(key);
      this.running--;
      this.waiting.shift()?.();
    });
    this.asked.set(key, made);
    return made;
  }

  private turn(): Promise<void> {
    return new Promise(resolve => {
      const start = () => { this.running++; resolve(); };
      if (this.running < AT_ONCE) start(); else this.waiting.push(start);
    });
  }
}

/** What a new chat's message box holds when it is opened to make an artifact. */
export const NEW_ARTIFACT = 'Make an artifact: ';
