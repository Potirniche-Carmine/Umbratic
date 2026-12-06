import {useEffect, useRef, useState} from 'react';

/** What Escape closes: the menu, panel or dialog opened last. The root view and every text field hand Escape here,
 * since a text field keeps its keys to itself in a browser; on macOS the window monitor takes Escape while any
 * handler is active, so it works even when no React view holds first responder. */
const stack: {current: () => void}[] = [];
const watchers = new Set<() => void>();
const notify = () => { watchers.forEach(watch => watch()); };

export function pressEscape(): boolean {
  const top = stack[stack.length - 1];
  if (!top) return false;
  top.current();
  return true;
}

/** True while at least one menu, dialog, panel or overlay can be closed with Escape. */
export function useEscapeActive(): boolean {
  const [active, setActive] = useState(() => stack.length > 0);
  useEffect(() => {
    const sync = () => setActive(stack.length > 0);
    watchers.add(sync);
    sync();
    return () => { watchers.delete(sync); };
  }, []);
  return active;
}

/** While `active`, Escape calls `close` (unless something opened later takes it first). */
export function useEscape(close: () => void, active = true) {
  const handler = useRef(close);
  handler.current = close;
  useEffect(() => {
    if (!active) return;
    const wasEmpty = stack.length === 0;
    stack.push(handler);
    if (wasEmpty) notify();
    return () => {
      const index = stack.indexOf(handler);
      if (index !== -1) stack.splice(index, 1);
      if (stack.length === 0) notify();
    };
  }, [active]);
}
