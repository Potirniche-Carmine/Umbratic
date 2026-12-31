// What the Artifacts page works out, without any view: one list from a project's artifacts or a Claude account's.
import type {Artifact, ClaudeArtifact, ClaudeArtifacts, FileView, ProviderId} from './protocol';

/** One row: a project's own has `artifact`, one of the Claude account `url` and `version`. */
export type ArtifactItem = {
  key: string; title: string; at: number; page: boolean; provider: ProviderId | null; kind?: string;
  artifact?: Artifact; url?: string; version?: string;
};

/** The Claude account is asked again when it was last asked longer ago than this. */
export const STALE_AFTER = 10 * 60_000;
export const CARD_GAP = 20;
/** What a new chat's message box holds when it is opened to make an artifact. */
export const NEW_ARTIFACT = 'Make an artifact: ';
const CARD_LEAST = 250, MOST_ARTIFACT_FILES = 16, MOST_PREVIEWS = 160, AT_ONCE = 6;

export const stale = (list: ClaudeArtifacts, now: number) => list.at === null || now - list.at > STALE_AFTER;

export function newestFirst(list: (Artifact | ClaudeArtifact)[]): ArtifactItem[] {
  return list.map((item): ArtifactItem => ('url' in item
    ? {key: item.url, title: item.title, at: Date.parse(item.updatedAt) || 0, page: item.page, provider: null,
      url: item.url, version: item.updatedAt, kind: item.kind}
    : {key: item.id, title: item.title, at: item.updatedAt, page: true, provider: item.provider, artifact: item}))
    .sort((a, b) => b.at - a.at);
}

/** An artifact's file under its title: where it is kept says nothing to the person. */
export function pageOf(file: FileView, title: string): FileView {
  const ext = /\.[a-z0-9]+$/i.exec(file.name)?.at(0) ?? '';
  const name = `${title}${ext}`;
  return {...file, name, relativePath: name};
}

/** How many cards stand beside each other in `width`, and how wide each is. */
export function cardGrid(width: number): {columns: number; card: number} {
  const columns = Math.max(1, Math.floor((width + CARD_GAP) / (CARD_LEAST + CARD_GAP)));
  return {columns, card: Math.floor((width - CARD_GAP * (columns - 1)) / columns)};
}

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
    }).finally(() => { this.inFlight.delete(key); });
    this.inFlight.set(key, promise);
    return promise;
  }

  prefetch(key: string, ask: () => Promise<FileView>): void {
    if (this.kept.has(key) || this.inFlight.has(key)) return;
    void this.load(key, ask).catch(() => null);
  }
}

export class Previews {
  private kept = new Map<string, string | null>();
  private asked = new Map<string, Promise<string | null>>();
  private waiting: (() => void)[] = [];
  private running = 0;

  get(key: string): string | null | undefined { return this.kept.get(key); }

  load(key: string, ask: () => Promise<string | null>): Promise<string | null> {
    const kept = this.kept.get(key);
    if (kept !== undefined) return Promise.resolve(kept);
    const under = this.asked.get(key);
    if (under) return under;
    const made = this.turn().then(ask).then(picture => {
      this.kept.set(key, picture);
      if (this.kept.size > MOST_PREVIEWS) {
        const oldest = this.kept.keys().next().value;
        if (oldest !== undefined) this.kept.delete(oldest);
      }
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
      const start = () => {
        this.running++;
        resolve();
      };
      if (this.running < AT_ONCE) start(); else this.waiting.push(start);
    });
  }
}
