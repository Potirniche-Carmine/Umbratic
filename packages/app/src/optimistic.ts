/** Pure helpers for optimistic list updates and rollback on failure. */

export function patchById<T extends {id: string}>(
  list: readonly T[],
  id: string,
  patch: Partial<T>,
): {next: T[]; prev: T | null} {
  const index = list.findIndex(item => item.id === id);
  if (index < 0) return {next: list as T[], prev: null};
  const prev = list[index];
  const updated = {...prev, ...patch};
  const next = list.slice();
  next[index] = updated;
  return {next, prev};
}

export function restoreById<T extends {id: string}>(
  list: readonly T[],
  prev: T,
  activeTicket: number | undefined,
  ticket: number,
): T[] {
  if (activeTicket !== ticket) return list as T[];
  const index = list.findIndex(item => item.id === prev.id);
  if (index < 0) return list as T[];
  const next = list.slice();
  next[index] = prev;
  return next;
}

export type RemovedItem<T> = {item: T; index: number};

export function removeByIds<T extends {id: string}>(
  list: readonly T[],
  ids: readonly string[],
): {next: T[]; removed: RemovedItem<T>[]} {
  if (!ids.length) return {next: list as T[], removed: []};
  const drop = new Set(ids);
  const next: T[] = [];
  const removed: RemovedItem<T>[] = [];
  for (let i = 0; i < list.length; i++) {
    const item = list[i];
    if (drop.has(item.id)) removed.push({item, index: i});
    else next.push(item);
  }
  return {next: removed.length ? next : (list as T[]), removed};
}

export function restoreRemoved<T extends {id: string}>(
  list: readonly T[],
  removed: readonly RemovedItem<T>[],
): T[] {
  if (!removed.length) return list as T[];
  const present = new Set(list.map(item => item.id));
  const missing = removed.filter(entry => !present.has(entry.item.id)).sort((a, b) => a.index - b.index);
  if (!missing.length) return list as T[];
  const next = list.slice();
  for (const entry of missing) {
    const at = Math.max(0, Math.min(entry.index, next.length));
    next.splice(at, 0, entry.item);
  }
  return next;
}

export function reorderByIds<T extends {id: string}>(list: readonly T[], ids: readonly string[]): T[] {
  const at = new Map(ids.map((id, index) => [id, index]));
  return list.slice().sort((a, b) => (at.get(a.id) ?? ids.length) - (at.get(b.id) ?? ids.length));
}
