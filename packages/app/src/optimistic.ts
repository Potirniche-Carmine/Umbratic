/** Pure helpers for showing a change before the engine has answered, and for taking it back when it refuses. */

/** A change on screen that the engine has not answered yet, and what it stands over: put back should it be refused. */
export type Waiting = {id: string; change: Record<string, unknown>; under: Record<string, unknown>};

/** What the engine says an item is now, with the changes it has not answered yet still over it. */
export function withWaiting<T extends {id: string}>(waiting: readonly Waiting[], item: T): T {
  let shown = item;
  for (const one of waiting) {
    if (one.id !== item.id) continue;
    for (const key of Object.keys(one.change)) one.under[key] = shown[key as keyof T];
    shown = {...shown, ...one.change};
  }
  return shown;
}

/** An item without a change that was refused: only what it changed goes back, and not where a later change stands. */
export function withoutRefused<T extends {id: string}>(waiting: readonly Waiting[], refused: Waiting, item: T): T {
  const later = waiting.slice(waiting.indexOf(refused) + 1).filter(one => one.id === refused.id);
  const back: Record<string, unknown> = {};
  for (const key of Object.keys(refused.change)) {
    const over = later.find(one => key in one.change);
    if (over) over.under[key] = refused.under[key];
    else back[key] = refused.under[key];
  }
  return {...item, ...back};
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
