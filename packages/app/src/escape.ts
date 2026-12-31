import {useEffect, useRef, useState} from 'react';

function createKeyStack() {
  /** What Escape closes: the menu, panel or dialog opened last. The root view and every text field hand Escape here,
   * since a text field keeps its keys to itself in a browser; on macOS the window monitor takes Escape while any
   * handler is active, so it works even when no React view holds first responder. */
  const stack: {current: () => void}[] = [];
  const watchers = new Set<() => void>();
  /** Shows a system notification (Notification Center on a Mac or an iPhone, a toast on Windows, the notification daemon
   * on Linux). Nothing in a browser. */
  const notify = () => { for (const watch of watchers) watch(); };
  return {
    press(): boolean {
      const top = stack.at(-1);
      if (!top) return false;
      top.current();
      return true;
    },
    useActive(): boolean {
      const [active, setActive] = useState(() => stack.length > 0);
      useEffect(() => {
        const sync = () => setActive(stack.length > 0);
        watchers.add(sync);
        sync();
        return () => { watchers.delete(sync); };
      }, []);
      return active;
    },
    use(handler: () => void, active = true) {
      const ref = useRef(handler);
      ref.current = handler;
      useEffect(() => {
        if (!active) return;
        const wasEmpty = stack.length === 0;
        stack.push(ref);
        if (wasEmpty) notify();
        return () => {
          const index = stack.indexOf(ref);
          if (index !== -1) stack.splice(index, 1);
          if (stack.length === 0) notify();
        };
      }, [active]);
    },
  };
}

/** What Escape closes: the overlay opened last. */
const escapeStack = createKeyStack();
/**
 * What Enter confirms: the confirm dialog opened last. Mirrors `useEscape` so Enter works on macOS, Windows, and web
 * even when no view inside a confirm dialog holds focus.
 */
const confirmStack = createKeyStack();

export const pressEscape = escapeStack.press;
/** True while at least one menu, dialog, panel or overlay can be closed with Escape. */
export const useEscapeActive = escapeStack.useActive;
/** While `active`, Escape calls `close` (unless something opened later takes it first). */
export const useEscape = escapeStack.use;
export const pressConfirm = confirmStack.press;
/** True while a confirm dialog can be confirmed with Enter. */
export const useConfirmActive = confirmStack.useActive;
/** While `active`, Enter calls `confirm` (unless a later confirm dialog takes it first). */
export const useConfirm = confirmStack.use;
