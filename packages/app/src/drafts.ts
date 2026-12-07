/**
 * What the person has written to a workstream and not sent, kept while the window is open so switching away does not
 * lose it. The composer starts from its workstream's draft; the workstreams and Home show a pencil where there is one.
 * Drafts are kept in memory only.
 */
const drafts = new Map<string, string>();
const listeners = new Set<() => void>();
let version = 0;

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
  if (had === hasDraft(id)) return;
  version += 1;
  listeners.forEach(listener => listener());
}

/** For `useSyncExternalStore`: told when a workstream gains or loses its draft. */
export function subscribeDrafts(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function draftsVersion(): number {
  return version;
}
