import type {AppBuild, UpdateResult} from './updates';

export type NativeUpdateState = {
  status: 'idle' | 'downloading' | 'verifying' | 'ready' | 'installing' | 'error';
  version?: string; error?: string; progress?: number;
};
export type UpdateSnapshot = {
  build: AppBuild | null; release: UpdateResult | null; native: NativeUpdateState;
  loaded: boolean; stateError: boolean; checking: boolean; action: 'prepare' | 'restart' | 'open' | null; error: string;
};
type Operations = {
  build: () => Promise<AppBuild>;
  check: (build: AppBuild, signal: AbortSignal) => Promise<UpdateResult>;
  state: () => Promise<NativeUpdateState>;
  prepare: (tag: string) => Promise<void>;
  open: (tag: string) => Promise<void>;
};
const running = (state: NativeUpdateState) => ['downloading', 'verifying', 'installing'].includes(state.status);
const message = (cause: unknown) => cause instanceof Error ? cause.message : 'The update could not be completed. Try again.';
/** The first automatic check runs as the app opens: a moment in, or as soon after as it can (`first`). */
export const FIRST_CHECK_MS = 5 * 1000;
/** Then it looks again this often while the app stays open. The engine looks for newer CLIs at the same times. */
export const CHECK_INTERVAL_MS = 10 * 60 * 60 * 1000;

/**
 * The app and Settings share one controller. Native owns the download and staged files. Automatic checks (the first as
 * the app opens, then every ten hours) run only while `setAutomatic(true)`; a check asked for in Settings always runs.
 */
export function createUpdateController(operations: Operations, pollMs = 500, timing = {firstCheckMs: FIRST_CHECK_MS, intervalMs: CHECK_INTERVAL_MS}) {
  let snapshot: UpdateSnapshot = {build: null, release: null, native: {status: 'idle'}, loaded: false, stateError: false, checking: false, action: null, error: ''};
  const listeners = new Set<() => void>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let checkTimer: ReturnType<typeof setInterval> | undefined;
  let firstTimer: ReturnType<typeof setTimeout> | undefined;
  let automaticChecks = true;
  /** The check as the app opens is still to run. */
  let firstDue = false;
  let generation = 0, reading = 0;
  let request: AbortController | null = null;
  const publish = (change: Partial<UpdateSnapshot>) => {
    snapshot = {...snapshot, ...change};
    listeners.forEach(listener => listener());
  };
  const stopTimer = () => { if (timer !== undefined) clearTimeout(timer); timer = undefined; };
  const refresh = async () => {
    stopTimer();
    const ownGeneration = generation, ownRead = ++reading;
    try {
      const state = await operations.state();
      if (ownGeneration !== generation || ownRead !== reading) return;
      // Acceptance may race the first read. Keep visible progress and the action
      // lock until native leaves idle or prepareUpdate finishes.
      const native = snapshot.action === 'prepare' && state.status === 'idle' ? snapshot.native : state;
      publish({native, loaded: true, stateError: false, ...(snapshot.stateError ? {error: ''} : {})});
    } catch (cause) {
      if (ownGeneration !== generation || ownRead !== reading) return;
      publish({loaded: true, stateError: true, error: message(cause)});
    }
    if (ownGeneration === generation && ownRead === reading && listeners.size && (running(snapshot.native) || snapshot.action === 'prepare') && !snapshot.stateError) {
      timer = setTimeout(() => { timer = undefined; void refresh(); }, pollMs);
    }
    first();
  };
  const available = () => snapshot.release?.kind === 'available' ? snapshot.release : null;
  const locked = () => !snapshot.loaded || snapshot.checking || snapshot.action !== null || (!snapshot.stateError && running(snapshot.native));
  const check = async (automatic: boolean) => {
    if (automatic && !automaticChecks) return;
    if (locked() || (!snapshot.stateError && snapshot.native.status === 'ready')) return;
    const ownRequest = new AbortController(), ownGeneration = generation;
    request = ownRequest;
    publish({checking: true, ...(!automatic ? {error: ''} : {})});
    try {
      if (snapshot.stateError) await refresh();
      if (ownRequest.signal.aborted || snapshot.stateError || running(snapshot.native) || snapshot.native.status === 'ready') return;
      const build = snapshot.build ?? await operations.build();
      if (ownRequest.signal.aborted) return;
      publish({build});
      const release = await operations.check(build, ownRequest.signal);
      if (!ownRequest.signal.aborted && ownGeneration === generation) publish({release});
    } catch (cause) {
      if (!automatic && !ownRequest.signal.aborted && ownGeneration === generation) publish({error: message(cause)});
    } finally {
      if (request === ownRequest) { request = null; publish({checking: false}); }
    }
  };
  /**
   * The check as the app opens waits for what it needs instead of being passed over: the updater's state, and the
   * person's own setting, which comes with the engine. On a computer where either takes longer than the first moment,
   * it would otherwise not run until the next one, ten hours on.
   */
  function first() {
    if (!firstDue || !automaticChecks || !snapshot.loaded) return;
    firstDue = false;
    void check(true);
  }
  return {
    getSnapshot: () => snapshot,
    hasUpdate: () => available() !== null || snapshot.native.status === 'ready',
    /** An update is downloaded and checked: a restart installs it. */
    isReady: () => !snapshot.stateError && snapshot.native.status === 'ready',
    /** Whether to look for a new version without being asked (`Settings.checkUpdates`). */
    setAutomatic(on: boolean) { automaticChecks = on; first(); },
    subscribe(listener: () => void) {
      listeners.add(listener);
      if (listeners.size === 1) {
        const ownGeneration = ++generation;
        publish({loaded: false});
        void refresh();
        firstTimer = setTimeout(() => {
          firstTimer = undefined;
          if (ownGeneration !== generation) return;
          firstDue = true;
          first();
        }, timing.firstCheckMs);
        checkTimer = setInterval(() => { void check(true); }, timing.intervalMs);
      }
      return () => {
        listeners.delete(listener);
        if (!listeners.size) {
          ++generation; ++reading; stopTimer();
          if (checkTimer !== undefined) clearInterval(checkTimer);
          if (firstTimer !== undefined) clearTimeout(firstTimer);
          checkTimer = undefined; firstTimer = undefined; firstDue = false;
          request?.abort(); request = null;
          publish({checking: false});
        }
      };
    },
    check: () => check(false),
    async prepare() {
      const release = available();
      if (locked() || snapshot.stateError || !release?.asset || snapshot.native.status === 'ready') return;
      publish({action: 'prepare', error: '', native: {status: 'downloading', version: release.version}});
      stopTimer(); ++reading;
      try {
        const pending = operations.prepare(release.tag);
        if (listeners.size) void refresh();
        await pending;
      } catch (cause) {
        stopTimer(); ++reading;
        publish({native: {status: 'error', version: release.version, error: message(cause)}});
      }
      finally { publish({action: null}); }
      if (snapshot.native.status !== 'error' && listeners.size) await refresh();
    },
    async restart(restart: () => Promise<void>) {
      if (locked() || snapshot.stateError || snapshot.native.status !== 'ready') return;
      publish({action: 'restart', error: ''});
      try {
        // The caller asks first when a team is at work; the engine keeps everything else as it goes.
        await restart();
        publish({native: {...snapshot.native, status: 'installing'}});
      } catch (cause) { publish({error: message(cause)}); }
      finally { publish({action: null}); }
      if (listeners.size) await refresh();
    },
    async open() {
      const release = available();
      if (locked() || !release || release.asset) return;
      publish({action: 'open', error: ''});
      try { await operations.open(release.tag); }
      catch (cause) { publish({error: message(cause)}); }
      finally { publish({action: null}); }
    },
  };
}
export type UpdateController = ReturnType<typeof createUpdateController>;

export function updatePresentation(snapshot: UpdateSnapshot) {
  const {native, release, build, action, checking} = snapshot;
  const version = native.version || (release?.kind === 'available' ? release.version : undefined);
  let label = 'Check for updates', press: 'check' | 'prepare' | 'restart' | 'open' = 'check';
  if (snapshot.stateError) label = 'Retry';
  else if (action === 'restart') label = 'Saving…';
  else if (native.status === 'installing') label = 'Restarting…';
  else if (native.status === 'downloading') label = Number.isFinite(native.progress) ? `Downloading ${Math.round(Math.max(0, Math.min(1, native.progress!)) * 100)}%` : 'Downloading…';
  else if (native.status === 'verifying') label = 'Verifying…';
  else if (native.status === 'ready') { label = 'Restart to update'; press = 'restart'; }
  else if (checking) label = 'Checking…';
  else if (action === 'open') label = 'Opening…';
  else if (release?.kind === 'available') {
    label = release.asset ? native.status === 'error' ? 'Retry update' : 'Update' : 'View release';
    press = release.asset ? 'prepare' : 'open';
  }
  const error = snapshot.error || (native.status === 'error' ? native.error || 'The update failed. Try again.' : '');
  const status = error || (release?.kind === 'current' ? 'No updates available.' : release?.kind === 'unpublished' ? 'No published release is available yet.' : '');
  return {
    title: version ? `Version ${version}` : build ? `Umbratic ${build.version}` : 'Umbratic',
    label, press, status, error: !!error,
    disabled: !snapshot.loaded || checking || action !== null || (!snapshot.stateError && running(native)),
    primary: press === 'prepare' || press === 'restart',
  };
}
