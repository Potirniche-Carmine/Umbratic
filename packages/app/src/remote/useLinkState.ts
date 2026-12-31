import {useEffect, useState} from 'react';
import type {RemoteEngine, RemoteState} from './client';

/** A drop made good within this is never shown. */
export const SHOWN_AFTER = 1_000;

/** Tells `show` where a link stands, but a drop of one that was up only once it has lasted `SHOWN_AFTER`. Returns what
 * stops it. */
export function followLink(link: Pick<RemoteEngine, 'state' | 'onState'>, show: (state: RemoteState) => void): () => void {
  let shown = link.state;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const stop = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  };
  const tell = (next: RemoteState) => {
    stop();
    shown = next;
    show(next);
  };
  const off = link.onState(next => {
    if (shown.kind !== 'ready' || next.kind !== 'connecting' || next.unreachable) tell(next);
    else timer ??= setTimeout(() => tell(link.state), SHOWN_AFTER);
  });
  show(link.state);
  return () => {
    stop();
    off();
  };
}

/** Where a link stands, for the screen. */
export function useLinkState(link: RemoteEngine): RemoteState {
  const [state, setState] = useState<RemoteState>(link.state);
  useEffect(() => followLink(link, setState), [link]);
  return state;
}

/** `on` once it has been so for `SHOWN_AFTER`; off at once. */
export function useLasting(on: boolean): boolean {
  const [lasted, setLasted] = useState(false);
  useEffect(() => {
    if (!on) {
      setLasted(false);
      return;
    }
    const timer = setTimeout(() => setLasted(true), SHOWN_AFTER);
    return () => clearTimeout(timer);
  }, [on]);
  return on && lasted;
}
