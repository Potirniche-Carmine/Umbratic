import {useCallback, useSyncExternalStore} from 'react';

/** Values that change often, each heard only by what shows that one: a streamed word does not draw the window again. */
export class Keyed<T> {
  private readonly values = new Map<string, T>();
  private readonly heard = new Map<string, Set<() => void>>();

  get(key: string): T | undefined { return this.values.get(key); }

  set(key: string, value: T | undefined) {
    if (Object.is(this.values.get(key), value)) return;
    if (value === undefined) this.values.delete(key); else this.values.set(key, value);
    this.heard.get(key)?.forEach(tell => tell());
  }

  /** Forgets every value but those of `keep`. */
  clear(keep: ReadonlySet<string> = new Set()) {
    for (const key of this.values.keys()) if (!keep.has(key)) this.set(key, undefined);
  }

  subscribe(key: string, tell: () => void): () => void {
    const told = this.heard.get(key) ?? new Set();
    this.heard.set(key, told.add(tell));
    return () => {
      told.delete(tell);
      if (told.size === 0 && this.heard.get(key) === told) this.heard.delete(key);
    };
  }
}

export function useKeyed<T>(store: Keyed<T>, key: string): T | undefined {
  return useSyncExternalStore(useCallback(tell => store.subscribe(key, tell), [store, key]), () => store.get(key));
}
