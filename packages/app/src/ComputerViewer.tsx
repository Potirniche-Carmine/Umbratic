import React, {memo, useCallback, useEffect, useState} from 'react';
import {LiveFrameViewer, pickMeta} from './BrowserViewer';
import type {ComputerFrame, ComputerSession} from './protocol';

function windowLabel(app: string, title: string): string {
  const safeApp = app.trim() || 'App';
  const safeTitle = title.trim();
  return safeTitle && safeTitle !== safeApp ? `${safeApp} \u00b7 ${safeTitle}` : safeApp;
}

type ComputerViewerProps = {
  /** The session being viewed (the last known metadata once it closes, so the final frame stays readable). */
  session: ComputerSession;
  /** Whether the agent still has this window open. */
  live: boolean;
  /** Pauses the header's breathing dot when another overlay covers the screen. */
  paused?: boolean;
  /** Subscribes this window to live frames for `id`, returning the unsubscribe function. */
  watch: (id: string) => () => void;
  /** Registers a listener for incoming `computerframe` events, returning the unsubscribe function. */
  listen: (heard: (frame: ComputerFrame) => void) => () => void;
  /** Says a frame of `id` is shown: the engine sends the next only then. */
  onShown: (id: string) => void; onClose: () => void;
};

/** Centered live preview dialog for an agent's active background computer-use window session. */
export const ComputerViewer = memo(function ComputerViewer({session, live, paused, watch, listen, onShown, onClose}: ComputerViewerProps) {
  const [meta, setMeta] = useState<{app: string; title: string} | null>(null);
  useEffect(() => setMeta(null), [session.id]);
  const onFrameMeta = useCallback((f: ComputerFrame) => {
    if (f.app || f.title) setMeta(p => (p && p.app === f.app && p.title === f.title ? p : {app: f.app, title: f.title}));
  }, []);
  const heading = windowLabel(pickMeta(live, session.app, meta?.app), pickMeta(live, session.title, meta?.title));
  return <LiveFrameViewer id={session.id} live={live} paused={paused}
    defaultSize={{width: session.width || 1280, height: session.height || 720}}
    icon="monitor" dialogLabel={heading} closeLabel="Close window view" closedText="Window closed"
    heading={heading} onFrameMeta={onFrameMeta} watch={watch} listen={listen} onShown={onShown} onClose={onClose} />;
});
