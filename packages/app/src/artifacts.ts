// What the Artifacts page works out, without any view: one list from a project's artifacts or a Claude account's.
import type {Artifact, ClaudeArtifact, ClaudeArtifacts, FileView, ProviderId} from './protocol';

/** One row: a project's own has `artifact`, one of the Claude account `url` and `version`. */
export type ArtifactItem = {
  key: string; title: string; at: number; page: boolean; provider: ProviderId | null;
  artifact?: Artifact; url?: string; version?: string;
};

/** The Claude account is asked again when it was last asked longer ago than this. */
export const STALE_AFTER = 10 * 60_000;

export function stale(list: ClaudeArtifacts, now: number): boolean {
  return list.at === null || now - list.at > STALE_AFTER;
}

export function newestFirst(list: (Artifact | ClaudeArtifact)[]): ArtifactItem[] {
  return list.map((item): ArtifactItem => ('url' in item
    ? {key: item.url, title: item.title, at: Date.parse(item.updatedAt) || 0, page: item.page, provider: null, url: item.url, version: item.updatedAt}
    : {key: item.id, title: item.title, at: item.updatedAt, page: true, provider: item.provider, artifact: item}))
    .sort((a, b) => b.at - a.at);
}

/** An artifact's file under its title: where it is kept says nothing to the person. */
export function pageOf(file: FileView, title: string): FileView {
  const extension = /\.[a-z0-9]+$/i.exec(file.name)?.[0] ?? '';
  const name = `${title}${extension}`;
  return {...file, name, relativePath: name};
}

/** What a new chat's message box holds when it is opened to make an artifact. */
export const NEW_ARTIFACT = 'Make an artifact: ';
