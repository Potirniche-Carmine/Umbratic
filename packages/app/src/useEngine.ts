import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Engine, type EngineStatus} from './engine';
import type {Activity, Extend, Extensions, Message, Methods, ProviderId, Settings, Snapshot, Step, TeamChoice, Workstream} from './protocol';

/** Where the engine listens and the key of this launch, as the host got them from the engine's first line. */
export type EngineProps = {url: string; key: string};

/** What an engine that has not said otherwise is taken to hold. */
export const DEFAULT_SETTINGS: Settings = {theme: 'system', sendWithEnter: true, reviewRounds: 3, maxWorkers: 3, access: 'auto', checkUpdates: true, shortcuts: {}, userName: '', composerWidth: null, panelWidth: null};

/** The workstream to show when the one on screen is gone: the engine's `current`, else the first of the folder, else any. */
function fallback(snapshot: Snapshot, folderId: string | null): string | null {
  const exists = (id: string | null) => !!id && snapshot.workstreams.some(item => item.id === id);
  if (exists(snapshot.current)) {
    const current = snapshot.workstreams.find(item => item.id === snapshot.current)!;
    if (!folderId || current.folderId === folderId) return current.id;
  }
  const inFolder = folderId ? snapshot.workstreams.find(item => item.folderId === folderId) : undefined;
  if (inFolder) return inFolder.id;
  if (folderId && snapshot.folders.some(item => item.id === folderId)) return null;
  return snapshot.workstreams[0]?.id ?? null;
}

/**
 * The engine as the interface sees it: the latest snapshot, the open workstream's chat and what its agents are doing,
 * and every action the screens take. One instance, at the root.
 */
export function useEngine(props: EngineProps | undefined) {
  const engine = useMemo(() => (props ? new Engine(props.url, props.key) : null), [props?.url, props?.key]);
  const [status, setStatus] = useState<EngineStatus>('connecting');
  /** How often everything was asked for again: what is on screen from before may have gaps. */
  const [reloads, setReloads] = useState(0);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [openId, setOpenId] = useState<string | null>(null);
  /** The folder on screen; it can have no workstream yet. */
  const [folderId, setFolderId] = useState<string | null>(null);
  const [messages, setMessages] = useState<Message[]>([]);
  const [activity, setActivity] = useState<Record<string, Activity>>({});
  /** The last tool each agent of the open workstream used, by handle. */
  const [last, setLast] = useState<Record<string, Step>>({});
  const [error, setError] = useState<string | null>(null);
  /** Settings changed on screen that the engine has not confirmed yet, each with the change that set it. */
  const [pending, setPending] = useState<{values: Partial<Settings>; tickets: Partial<Record<keyof Settings, number>>}>({values: {}, tickets: {}});
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const settingTicket = useRef(0);
  const openRef = useRef<string | null>(null);
  const folderRef = useRef<string | null>(null);
  const snapshotRef = useRef<Snapshot | null>(null);
  const opening = useRef(0);

  const fail = useCallback((cause: unknown) => setError(cause instanceof Error ? cause.message : String(cause)), []);
  useEffect(() => {
    if (!error) return;
    const timer = setTimeout(() => setError(null), 6000);
    return () => clearTimeout(timer);
  }, [error]);

  const call = useCallback(<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> => {
    if (!engine) return Promise.reject(new Error('The Umbratic engine did not start.'));
    return engine.call(method, params);
  }, [engine]);

  const open = useCallback((id: string | null) => {
    const ticket = ++opening.current;
    if (id !== openRef.current) { setMessages([]); setActivity({}); setLast({}); }
    openRef.current = id;
    setOpenId(id);
    if (!id) return;
    const workstream = snapshotRef.current?.workstreams.find(item => item.id === id);
    if (workstream) { folderRef.current = workstream.folderId; setFolderId(workstream.folderId); }
    call('workstreams.open', {id}).then(result => {
      if (ticket !== opening.current) return;
      setMessages(result.messages);
      setActivity(Object.fromEntries(result.activity.map(item => [item.handle, item])));
      setLast(Object.fromEntries(result.last.map(step => [step.handle, step])));
    }, fail);
  }, [call, fail]);

  const accept = useCallback((next: Snapshot) => {
    snapshotRef.current = next;
    setSnapshot(next);
    const current = openRef.current;
    if (current && next.workstreams.some(item => item.id === current)) return;
    const folder = folderRef.current && next.folders.some(item => item.id === folderRef.current) ? folderRef.current : null;
    const target = fallback(next, folder);
    if (!target) {
      const keep = folder ?? next.folders[0]?.id ?? null;
      folderRef.current = keep; setFolderId(keep);
    }
    if (target !== current) open(target);
  }, [open]);

  useEffect(() => {
    if (!settingsError) return;
    const timer = setTimeout(() => setSettingsError(null), 6000);
    return () => clearTimeout(timer);
  }, [settingsError]);

  useEffect(() => {
    if (!engine) return;
    /** Everything on screen again: after a reconnect, and when the engine says this window missed events. */
    const reload = () => {
      const shown = openRef.current;
      setReloads(count => count + 1);
      engine.call('snapshot', {}).then(result => {
        accept(result);
        if (shown && shown === openRef.current) open(shown);
      }, fail);
    };
    const offs = [
      engine.onStatus(next => {
        setStatus(next);
        if (next === 'open') reload();
      }),
      engine.onBehind(reload),
      engine.on('snapshot', accept),
      engine.on('message', message => {
        if (message.workstreamId !== openRef.current) return;
        setMessages(list => (list.some(item => item.id === message.id) ? list : [...list, message]));
        if (message.main && message.from !== 'user') engine.call('workstreams.read', {id: message.workstreamId}).catch(() => undefined);
      }),
      engine.on('activity', item => {
        if (item.workstreamId !== openRef.current) return;
        setActivity(map => ({...map, [item.handle]: item}));
      }),
      engine.on('step', step => {
        if (step.workstreamId === openRef.current && step.kind === 'tool') setLast(map => ({...map, [step.handle]: step}));
      }),
    ];
    return () => { offs.forEach(off => off()); engine.close(); };
  }, [engine, accept, open, fail]);

  /** Asks for the snapshot after a change, in case the engine's own push is still on its way. */
  const refresh = useCallback(() => call('snapshot', {}).then(accept, fail), [call, accept, fail]);

  const workstreams = snapshot?.workstreams ?? [];
  const workstream: Workstream | null = workstreams.find(item => item.id === openId) ?? null;
  const folder = snapshot?.folders.find(item => item.id === (workstream?.folderId ?? folderId)) ?? null;

  const actions = useMemo(() => ({
    open,
    openFolder(id: string) {
      const first = snapshotRef.current?.workstreams.find(item => item.folderId === id);
      folderRef.current = id; setFolderId(id);
      open(first?.id ?? null);
    },
    send(body: string) {
      const id = openRef.current;
      if (!id) return;
      call('send', {workstreamId: id, body}).then(message => {
        if (openRef.current === id) setMessages(list => (list.some(item => item.id === message.id) ? list : [...list, message]));
      }, fail);
    },
    stop() { if (openRef.current) call('stop', {workstreamId: openRef.current}).catch(fail); },
    /** Everything one agent did in a run of the open workstream, oldest first. */
    loadSteps(runId: string, handle: string): Promise<Step[]> {
      const id = openRef.current;
      return id ? call('steps', {workstreamId: id, runId, handle}) : Promise.resolve([]);
    },
    /** Calls `heard` with each thing an agent does from now on. Returns what stops it. */
    onStep(heard: (step: Step) => void): () => void { return engine ? engine.on('step', heard) : () => undefined; },
    onExtensions(heard: (listed: Extensions) => void): () => void { return engine ? engine.on('extensions', heard) : () => undefined; },
    async createWorkstream(folder: string, name: string) {
      try { const created = await call('workstreams.create', {folderId: folder, name}); await refresh(); open(created.id); } catch (cause) { fail(cause); }
    },
    renameWorkstream(id: string, name: string) { call('workstreams.rename', {id, name}).then(refresh, fail); },
    removeWorkstream(id: string) { call('workstreams.remove', {id}).then(refresh, fail); },
    setTeam(id: string, team: TeamChoice) {
      call('workstreams.setTeam', {id, team}).then(updated => {
        const current = snapshotRef.current;
        if (current) accept({...current, workstreams: current.workstreams.map(item => (item.id === updated.id ? updated : item))});
      }, fail);
    },
    async addFolder(path: string) {
      try {
        const added = await call('folders.add', {path});
        const next = await call('snapshot', {});
        accept(next);
        const first = next.workstreams.find(item => item.folderId === added.id);
        folderRef.current = added.id; setFolderId(added.id);
        open(first?.id ?? null);
      } catch (cause) { fail(cause); }
    },
    renameFolder(id: string, name: string) { call('folders.rename', {id, name}).then(refresh, fail); },
    removeFolder(id: string) { call('folders.remove', {id}).then(refresh, fail); },
    /** Looks for the CLIs again; with `updates`, for their newest versions too. Ends when the engine has looked. */
    refreshProviders(updates?: boolean) { return call('providers.refresh', {updates}).then(accept, fail); },
    install(provider: ProviderId) { call('providers.install', {provider}).catch(fail); },
    update(provider: ProviderId) { call('providers.update', {provider}).catch(fail); },
    signIn(provider: ProviderId) { call('providers.signIn', {provider}).catch(fail); },
    signOut(provider: ProviderId) { call('providers.signOut', {provider}).catch(fail); },
    /** Sends an authentication code from the browser to a CLI waiting for one during sign-in. */
    submitCode(provider: ProviderId, code: string) { return call('providers.submitCode', {provider, code}).then(() => undefined, cause => { fail(cause); throw cause; }); },
    /** Has the engine ask a CLI for its account and its usage limits again. */
    askLimits(provider: ProviderId) { call('providers.limits', {provider}).catch(fail); },
    /** Stops an install, an update or a sign-in. */
    cancel(provider: ProviderId) { call('providers.cancel', {provider}).catch(fail); },
    /** A CLI's plugins, connectors and skills, asked of the CLI itself. Whoever asks says what went wrong. */
    extensions(provider: ProviderId) { return call('providers.extensions', {provider}); },
    /** The first `most` plugins that match what was typed, among everything the CLI's marketplaces offer. */
    plugins(provider: ProviderId, query: string, most: number) { return call('providers.plugins', {provider, query, most}); },
    /** One change to a CLI's plugins or connectors, made by its own command; the lists as they are after it. */
    extend(change: Extend) { return call('providers.extend', change); },
    browse(path?: string, files?: boolean) { return call('browse', {path, files}); },
    /** Reads a file inside one of the workspace folders for the in-app file viewer. */
    readFile(folderId: string, path: string) { return call('files.read', {folderId, path}); },
    dismissError() { setError(null); },
    /**
     * Shows the change at once and saves it. When the engine refuses, the change is taken back and the reason shown
     * beside the settings.
     */
    setSettings(change: Partial<Settings>) {
      const ticket = ++settingTicket.current;
      const keys = Object.keys(change) as (keyof Settings)[];
      setSettingsError(null);
      setPending(state => {
        const tickets = {...state.tickets};
        keys.forEach(key => { tickets[key] = ticket; });
        return {values: {...state.values, ...change}, tickets};
      });
      const settle = () => setPending(state => {
        const values = {...state.values}, tickets = {...state.tickets};
        keys.forEach(key => { if (tickets[key] === ticket) { delete values[key]; delete tickets[key]; } });
        return {values, tickets};
      });
      call('settings.set', change).then(settings => {
        const current = snapshotRef.current;
        if (current) { snapshotRef.current = {...current, settings}; setSnapshot(snapshotRef.current); }
        settle();
      }, cause => {
        settle();
        setSettingsError(cause instanceof Error ? cause.message : String(cause));
      });
    },
  }), [engine, open, call, fail, accept, refresh]);

  const settings = useMemo<Settings>(() => ({...DEFAULT_SETTINGS, ...snapshot?.settings, ...pending.values}), [snapshot?.settings, pending.values]);

  return {engine: !!engine, status, snapshot, workstream, folder, messages, activity, last, error, settings, settingsError, reloads, actions};
}

export type EngineApi = ReturnType<typeof useEngine>;
export type Actions = EngineApi['actions'];
