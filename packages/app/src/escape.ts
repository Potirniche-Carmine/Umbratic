import {useEffect, useRef} from 'react';

/** What Escape closes: the menu, panel or dialog opened last. The root view and every text field hand Escape here,
 * since a text field keeps its keys to itself in a browser. */
const stack: {current: () => void}[] = [];

export function pressEscape(): boolean {
  const top = stack[stack.length - 1];
  if (!top) return false;
  top.current();
  return true;
}

/** While `active`, Escape calls `close` (unless something opened later takes it first). */
export function useEscape(close: () => void, active = true) {
  const handler = useRef(close);
  handler.current = close;
  useEffect(() => {
    if (!active) return;
    stack.push(handler);
    return () => { stack.splice(stack.indexOf(handler), 1); };
  }, [active]);
}
