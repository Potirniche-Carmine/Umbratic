import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Engine, type EngineStatus} from './engine';
import type {Activity, Agent, ContextUsage, Extend, Extensions, ImageAttachment, Message, Methods, Provider, ProviderId, Role, SavedSeats, Seat, Settings, Snapshot, Step, Team, TeamChoice, Theme, Workstream} from './protocol';

/** Where the engine listens, the launch key, and the saved theme as the host read them from the engine's first line. */
export type EngineProps = {url: string; key: string; theme?: Theme};

/** What an engine that has not said otherwise is taken to hold. */
export const DEFAULT_SETTINGS: Settings = {theme: 'system', sendWithEnter: true, reviewRounds: 2, maxWorkers: 3, access: 'auto', checkUpdates: true, shortcuts: {}, userName: '', composerWidth: null, panelWidth: null, sidebarWidth: null, showContext: false};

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

function seatsFromAgents(agents: Agent[]): SavedSeats {
  const toSeat = (agent: Agent): Seat => ({provider: agent.provider, model: agent.model, effort: agent.effort});
  const lead = agents.find(agent => agent.role === 'lead') ?? agents[0];
  const reviewer = agents.find(agent => agent.role === 'reviewer');
  return {
    lead: toSeat(lead),
    workers: agents.filter(agent => agent.role === 'worker').map(toSeat),
    reviewer: reviewer ? toSeat(reviewer) : null,
  };
}

/** Builds an immediate optimistic team preview before the engine confirms `workstreams.setTeam`. */
function optimisticTeam(workstream: Workstream, choice: TeamChoice, providers: Provider[]): Team {
  const providerOf = (id: ProviderId) => providers.find(item => item.id === id);
  const nameOf = (id: ProviderId) => providerOf(id)?.agent ?? id;
  if (!choice.auto) {
    const seatAgent = (handle: string, role: Role, seat: Seat): Agent => ({
      handle,
      role,
      name: nameOf(seat.provider),
      provider: seat.provider,
      model: seat.model,
      effort: seat.effort,
    });
    // Switching Auto -> Custom matches the engine: restore previously customized seats, or start fresh with 1 worker.
    const seats: SavedSeats = workstream.team.auto
      ? (workstream.team.saved ?? {lead: choice.lead, workers: choice.workers.slice(0, 1), reviewer: choice.reviewer})
      : {lead: choice.lead, workers: choice.workers, reviewer: choice.reviewer};
    return {
      agents: [
        seatAgent('lead', 'lead', seats.lead),
        ...seats.workers.map((worker, index) => seatAgent(`worker-${index + 1}`, 'worker', worker)),
        ...(seats.reviewer ? [seatAgent('reviewer', 'reviewer', seats.reviewer)] : []),
      ],
      access: choice.access,
      auto: null,
    };
  }
  const auto = choice.auto;
  let agents = workstream.team.agents.map(agent => {
    const chosen = agent.role === 'lead' ? auto.lead
      : agent.role === 'worker' ? auto.workers
      : auto.reviewer;
    if (!chosen || chosen === agent.provider) return agent;
    const provider = providerOf(chosen);
    return {
      ...agent,
      provider: chosen,
      name: provider?.agent ?? agent.name,
      model: provider?.models[0]?.id ?? 'default',
    };
  });
  if (!agents.some(agent => agent.role === 'reviewer')) {
    const leadProvider = agents.find(agent => agent.role === 'lead')?.provider;
    const reviewerId = auto.reviewer
      ?? providers.find(item => item.signedIn && item.id !== leadProvider)?.id
      ?? providers.find(item => item.signedIn)?.id
      ?? leadProvider
      ?? 'claude';
    const provider = providerOf(reviewerId);
    agents = [...agents, {
      handle: 'reviewer',
      role: 'reviewer',
      name: provider?.agent ?? reviewerId,
      provider: reviewerId,
      model: provider?.models[0]?.id ?? 'default',
      effort: 'default',
    }];
  }
  const saved = workstream.team.auto ? (workstream.team.saved ?? undefined) : seatsFromAgents(workstream.team.agents);
  return {agents, access: choice.access, auto, ...(saved ? {saved} : null)};
}

function sameSeat(a: Seat | null | undefined, b: Seat | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return a.provider === b.provider && a.model === b.model && a.effort === b.effort;
}

function sameSaved(a: SavedSeats | null | undefined, b: SavedSeats | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return sameSeat(a.lead, b.lead)
    && sameSeat(a.reviewer, b.reviewer)
    && a.workers.length === b.workers.length
    && a.workers.every((seat, index) => sameSeat(seat, b.workers[index]));
}

function sameTeam(a: Team, b: Team): boolean {
  if (a.access !== b.access || !!a.auto !== !!b.auto) return false;
  if (a.auto && b.auto && (a.auto.lead !== b.auto.lead || a.auto.workers !== b.auto.workers || a.auto.reviewer !== b.auto.reviewer || a.auto.speed !== b.auto.speed)) {
    return false;
  }
  if (!sameSaved(a.saved, b.saved)) return false;
  if (a.agents.length !== b.agents.length) return false;
  return a.agents.every((agent, index) => {
    const other = b.agents[index];
    return agent.handle === other.handle
      && agent.role === other.role
      && agent.name === other.name
      && agent.provider === other.provider
      && agent.model === other.model
      && agent.effort === other.effort;
  });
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
  /** Home is on screen: no workstream is open, so nothing is read by being looked at. */
  const [home, setHome] = useState(false);
  const [messages, setMessages] = useState<Message[]>([]);
  const [loadingMessages, setLoadingMessages] = useState(false);
  const [activity, setActivity] = useState<Record<string, Activity>>({});
  /** Live context-window updates per workstream, kept separate from `snapshot` so token ticks do not re-render the app. */
  const [liveContexts, setLiveContexts] = useState<Record<string, ContextUsage>>({});
  const [error, setError] = useState<string | null>(null);
  /** Settings changed on screen that the engine has not confirmed yet, each with the change that set it. */
  const [pending, setPending] = useState<{values: Partial<Settings>; tickets: Partial<Record<keyof Settings, number>>}>({values: {}, tickets: {}});
  /** Workstream teams changed on screen that the engine has not confirmed yet, keyed by workstream id. */
  const [pendingTeams, setPendingTeams] = useState<Record<string, {choice: TeamChoice; ticket: number}>>({});
  const [settingsError, setSettingsError] = useState<string | null>(null);
  /** Cached plugins, connectors, and skills per provider, kept warm from engine events and pre-fetched once per session. */
  const [extensionsByProvider, setExtensionsByProvider] = useState<Partial<Record<ProviderId, Extensions>>>({});
  const extensionsRef = useRef<Partial<Record<ProviderId, Extensions>>>({});
  const prewarmedProviders = useRef(new Set<ProviderId>());
  const settingTicket = useRef(0);
  const teamTicket = useRef(0);
  const latestTeamTickets = useRef<Record<string, number>>({});
  const openRef = useRef<string | null>(null);
  const homeRef = useRef(false);
  const folderRef = useRef<string | null>(null);
  const snapshotRef = useRef<Snapshot | null>(null);
  /** The workstream last open in each folder, which its square on the rail opens again. */
  const lastIn = useRef<Record<string, string>>({});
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

  const keepExtensions = useCallback((listed: Extensions) => {
    extensionsRef.current = {...extensionsRef.current, [listed.provider]: listed};
    setExtensionsByProvider(current => (current[listed.provider] === listed ? current : {...current, [listed.provider]: listed}));
  }, []);

  const warmExtensions = useCallback((providers: Provider[]) => {
    for (const provider of providers) {
      if (!provider.installed) continue;
      if (extensionsRef.current[provider.id] || prewarmedProviders.current.has(provider.id)) continue;
      prewarmedProviders.current.add(provider.id);
      call('providers.extensions', {provider: provider.id}).then(keepExtensions, () => undefined);
    }
  }, [call, keepExtensions]);

  const open = useCallback((id: string | null) => {
    if (id) { homeRef.current = false; setHome(false); }
    const ticket = ++opening.current;
    const switching = id !== openRef.current;
    if (switching) { setMessages([]); setActivity({}); }
    openRef.current = id;
    setOpenId(id);
    if (!id) { setLoadingMessages(false); return; }
    if (switching) setLoadingMessages(true);
    const workstream = snapshotRef.current?.workstreams.find(item => item.id === id);
    if (workstream) { folderRef.current = workstream.folderId; setFolderId(workstream.folderId); lastIn.current[workstream.folderId] = id; }
    call('workstreams.open', {id}).then(result => {
      if (ticket !== opening.current) return;
      setMessages(result.messages);
      setActivity(Object.fromEntries(result.activity.map(item => [item.handle, item])));
      setLoadingMessages(false);
    }, cause => {
      if (ticket === opening.current) setLoadingMessages(false);
      fail(cause);
    });
  }, [call, fail]);

  const accept = useCallback((next: Snapshot) => {
    snapshotRef.current = next;
    setSnapshot(next);
    setLiveContexts(prev => (Object.keys(prev).length ? {} : prev));
    warmExtensions(next.providers);
    if (homeRef.current) return;
    const current = openRef.current;
    if (current && next.workstreams.some(item => item.id === current)) return;
    const folder = folderRef.current && next.folders.some(item => item.id === folderRef.current) ? folderRef.current : null;
    const target = fallback(next, folder);
    if (!target) {
      const keep = folder ?? next.folders[0]?.id ?? null;
      folderRef.current = keep; setFolderId(keep);
    }
    if (target !== current) open(target);
  }, [open, warmExtensions]);

  useEffect(() => {
    if (!settingsError) return;
    const timer = setTimeout(() => setSettingsError(null), 6000);
    return () => clearTimeout(timer);
  }, [settingsError]);

  useEffect(() => {
    if (!engine) return;
    extensionsRef.current = {};
    prewarmedProviders.current.clear();
    latestTeamTickets.current = {};
    setExtensionsByProvider({});
    setPendingTeams({});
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
      engine.on('extensions', keepExtensions),
      engine.on('message', message => {
        if (message.workstreamId !== openRef.current) return;
        setMessages(list => (list.some(item => item.id === message.id) ? list : [...list, message]));
        if (message.main && message.from !== 'user') engine.call('workstreams.read', {id: message.workstreamId}).catch(() => undefined);
      }),
      engine.on('activity', item => {
        if (item.workstreamId !== openRef.current) return;
        setActivity(map => {
          const prev = map[item.handle];
          return prev && prev.working === item.working ? map : {...map, [item.handle]: item};
        });
      }),
      engine.on('context', ({workstreamId, context}) => {
        setLiveContexts(map => {
          const prev = map[workstreamId];
          if (prev && prev.used === context.used && prev.window === context.window && prev.cached === context.cached && prev.compacting === context.compacting && prev.hasSession === context.hasSession) {
            return map;
          }
          return {...map, [workstreamId]: context};
        });
      }),
    ];
    return () => { offs.forEach(off => off()); engine.close(); };
  }, [engine, accept, open, fail, keepExtensions]);

  /** Asks for the snapshot after a change, in case the engine's own push is still on its way. */
  const refresh = useCallback(() => call('snapshot', {}).then(accept, fail), [call, accept, fail]);

  const effectiveSnapshot = useMemo<Snapshot | null>(() => {
    if (!snapshot || !Object.keys(pendingTeams).length) return snapshot;
    return {
      ...snapshot,
      workstreams: snapshot.workstreams.map(item => {
        const pendingTeam = pendingTeams[item.id];
        return pendingTeam ? {...item, team: optimisticTeam(item, pendingTeam.choice, snapshot.providers)} : item;
      }),
    };
  }, [snapshot, pendingTeams]);

  const workstreams = effectiveSnapshot?.workstreams ?? [];
  const workstream: Workstream | null = workstreams.find(item => item.id === openId) ?? null;
  const leadContext: ContextUsage | null = (openId ? liveContexts[openId] : undefined) ?? workstream?.context ?? null;
  const folder = effectiveSnapshot?.folders.find(item => item.id === (workstream?.folderId ?? folderId)) ?? null;

  const actions = useMemo(() => ({
    open,
    /** Shows Home, with no workstream open. */
    goHome() {
      homeRef.current = true; setHome(true);
      open(null);
    },
    openFolder(id: string) {
      homeRef.current = false; setHome(false);
      const inFolder = snapshotRef.current?.workstreams.filter(item => item.folderId === id) ?? [];
      const target = inFolder.find(item => item.id === lastIn.current[id]) ?? inFolder[0];
      folderRef.current = id; setFolderId(id);
      open(target?.id ?? null);
    },
    /** Marks a workstream's replies read without opening it. */
    markRead(id: string) { call('workstreams.read', {id}).then(refresh, fail); },
    send(body: string, images?: ImageAttachment[]) {
      const id = openRef.current;
      if (!id) return;
      call('send', images?.length ? {workstreamId: id, body, images} : {workstreamId: id, body}).then(message => {
        if (openRef.current === id) setMessages(list => (list.some(item => item.id === message.id) ? list : [...list, message]));
      }, fail);
    },
    readImage(path: string): Promise<string> { return call('images.read', {path}); },
    stop() {
      const id = openRef.current;
      if (!id) return;
      call('stop', {workstreamId: id}).then(() => {
        if (openRef.current === id) setActivity({});
        refresh();
      }, fail);
    },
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
      const ticket = ++teamTicket.current;
      latestTeamTickets.current[id] = ticket;
      setPendingTeams(state => ({...state, [id]: {choice: team, ticket}}));
      const clearPending = () => setPendingTeams(state => {
        if (state[id]?.ticket !== ticket) return state;
        const next = {...state};
        delete next[id];
        return next;
      });
      call('workstreams.setTeam', {id, team}).then(updated => {
        if (latestTeamTickets.current[id] === ticket) {
          const current = snapshotRef.current;
          if (current) {
            const existing = current.workstreams.find(item => item.id === updated.id);
            if (!existing || !sameTeam(existing.team, updated.team)) {
              const next = {...current, workstreams: current.workstreams.map(item => (item.id === updated.id ? updated : item))};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
        }
        clearPending();
      }, cause => {
        clearPending();
        fail(cause);
      });
    },
    compactSession(id: string) {
      call('workstreams.compact', {id}).catch(fail);
    },
    newSession(id: string) {
      call('workstreams.newSession', {id}).catch(fail);
    },
    async addFolder(path: string) {
      try {
        const added = await call('folders.add', {path});
        const next = await call('snapshot', {});
        accept(next);
        const first = next.workstreams.find(item => item.folderId === added.id);
        homeRef.current = false; setHome(false);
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
    extensions(provider: ProviderId, refresh?: boolean) {
      return call('providers.extensions', refresh === undefined ? {provider} : {provider, refresh}).then(listed => {
        keepExtensions(listed);
        return listed;
      });
    },
    /** The first `most` plugins that match what was typed, among everything the CLI's marketplaces offer. */
    plugins(provider: ProviderId, query: string, most: number) { return call('providers.plugins', {provider, query, most}); },
    /** One change to a CLI's plugins or connectors, made by its own command; the lists as they are after it. */
    extend(change: Extend) {
      return call('providers.extend', change).then(listed => {
        keepExtensions(listed);
        return listed;
      });
    },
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
  }), [engine, open, call, fail, accept, refresh, keepExtensions]);

  const settings = useMemo<Settings>(() => ({...DEFAULT_SETTINGS, ...snapshot?.settings, ...pending.values}), [snapshot?.settings, pending.values]);

  return {engine: !!engine, status, snapshot: effectiveSnapshot, home, workstream, leadContext, folder, messages, loadingMessages, activity, error, settings, settingsError, reloads, extensionsByProvider, actions};
}

export type EngineApi = ReturnType<typeof useEngine>;
export type Actions = EngineApi['actions'];
