// What a chat is drawn with that must stay the very same object while nothing about it changed: rows reload on a new one.
import {useRef} from 'react';
import type {Actions} from './useEngine';
import type {StepsSource} from './Work';

/** What `make` made for a chat, the same each time the chat is open until `deps` change: what is drawn from it stays. */
export function usePerChat<T>(id: string, make: (id: string) => T, deps: readonly unknown[]): T {
  const kept = useRef<{deps: readonly unknown[]; made: Map<string, T>}>({deps, made: new Map()});
  if (kept.current.deps.some((dep, at) => dep !== deps[at])) kept.current = {deps, made: new Map()};
  const known = kept.current.made.get(id);
  if (known !== undefined) return known;
  const fresh = make(id);
  kept.current.made.set(id, fresh);
  return fresh;
}

/** Where the steps of one chat's agents come from. */
export function stepsOf(actions: Actions, channelId: string): StepsSource {
  return {
    channelId,
    load: (runId, handle, options) => actions.loadSteps(runId, handle, options, channelId),
    listen: actions.onStep,
    cached: (runId, handle) => actions.cachedSteps(runId, handle, channelId),
    cache: (runId, handle, steps, hasMore) => actions.cacheSteps({runId, handle}, {steps, hasMore}, channelId),
    watch: target => actions.watchSteps(target, channelId),
  };
}
