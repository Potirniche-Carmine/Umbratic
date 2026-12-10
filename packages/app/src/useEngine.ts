import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {configureDraftSaver, flushDrafts, hydrateDrafts} from './drafts';
import {Engine, type EngineStatus} from './engine';
import {onWillTerminate, onWindowBlur} from './host';
import {keepNotes, tellNote} from './notes';
import type {Activity, Agent, ContextUsage, Extend, Extensions, ImageAttachment, Landing, LandingAction, Message, Methods, Provider, ProviderId, Role, SavedSeats, Seat, Settings, Snapshot, Step, Team, TeamChoice, Theme, Workstream} from './protocol';
import {reconcileSplit} from './split';

/** Where the engine listens, the launch key, and the saved theme as the host read them from the engine's first line. */
export type EngineProps = {url: string; key: string; theme?: Theme};

/** What an engine that has not said otherwise is taken to hold. */
export const DEFAULT_SETTINGS: Settings = {
  theme: 'system', sendWithEnter: true, reviewRounds: 2, maxWorkers: 3, access: 'auto', checkUpdates: true,
  shortcuts: {}, userName: '', composerWidth: null, panelWidth: null, sidebarWidth: null, showContext: false, keepAwake: false,
  browser: {enabled: false, claude: true, codex: true, antigravity: true, grok: true},
  worktrees: true, copyIgnored: ['.env', '.env.local', '.env.development'], reviewCadence: 'completion', landingMode: 'ask', expert: false,
  autoNewTopic: true, autoNewTopicDirect: false, bringChatOnSwitch: false, queueMessages: false, efforts: {},
};

const MAX_MESSAGE_CACHE = 8;
const MAX_STEP_CACHE = 48;

export type CachedSteps = {steps: Step[]; hasMore: boolean};
export type StepWatchTarget = {runId: string; handle: string};

function mergeMessages(base: Message[], extras: Message[]): Message[] {
  if (!extras.length) return base;
  const byId = new Map<string, Message>();
  for (const item of base) byId.set(item.id, item);
  let added = false;
  for (const item of extras) {
    if (!byId.has(item.id)) {
      byId.set(item.id, item);
      added = true;
    }
  }
  if (!added) return base;
  return Array.from(byId.values()).sort((a, b) => a.seq - b.seq);
}

function appendMessage(list: Message[], message: Message): Message[] {
  if (list.some(item => item.id === message.id)) return list;
  const last = list[list.length - 1];
  if (!last || message.seq >= last.seq) return [...list, message];
  return [...list, message].sort((a, b) => a.seq - b.seq);
}

function stepCacheKey(workstreamId: string, runId: string, handle: string): string {
  return `${workstreamId}:${runId}:${handle}`;
}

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

function sameAgents(a: Agent[], b: Agent[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let index = 0; index < a.length; index++) {
    const left = a[index], right = b[index];
    if (left.handle !== right.handle
      || left.role !== right.role
      || left.name !== right.name
      || left.provider !== right.provider
      || left.model !== right.model
      || left.effort !== right.effort) {
      return false;
    }
  }
  return true;
}

/** Builds an immediate optimistic team preview before the engine confirms `workstreams.setTeam`. */
function optimisticTeam(workstream: Workstream, choice: TeamChoice, providers: Provider[]): Team {
  const providerOf = (id: ProviderId) => providers.find(item => item.id === id);
  const nameOf = (id: ProviderId) => providerOf(id)?.agent ?? id;
  const seatAgent = (handle: string, role: Role, seat: Seat): Agent => ({
    handle,
    role,
    name: nameOf(seat.provider),
    provider: seat.provider,
    model: seat.model,
    effort: seat.effort,
  });
  const mode = choice.mode ?? (choice.auto ? 'auto' : 'custom');
  if (mode === 'direct') {
    const saved = workstream.team.mode === 'custom'
      ? seatsFromAgents(workstream.team.agents)
      : (workstream.team.saved ?? undefined);
    const leadAgent = seatAgent('lead', 'lead', choice.lead);
    return {
      agents: sameAgents(workstream.team.agents, [leadAgent]) ? workstream.team.agents : [leadAgent],
      access: choice.access,
      auto: null,
      mode: 'direct',
      ...(saved ? {saved} : null),
    };
  }
  if (mode === 'custom') {
    // Switching Auto or Direct -> Custom preserves customized seats when present, else starts with 1 worker.
    const seats: SavedSeats = workstream.team.mode !== 'custom'
      ? (workstream.team.saved
        ? {...workstream.team.saved, ...(workstream.team.mode === 'direct' ? {lead: choice.lead} : null)}
        : {lead: choice.lead, workers: choice.workers.length ? choice.workers.slice(0, 1) : [choice.lead], reviewer: choice.reviewer})
      : {lead: choice.lead, workers: choice.workers, reviewer: choice.reviewer};
    const nextAgents = [
      seatAgent('lead', 'lead', seats.lead),
      ...seats.workers.map((worker, index) => seatAgent(`worker-${index + 1}`, 'worker', worker)),
      ...(seats.reviewer ? [seatAgent('reviewer', 'reviewer', seats.reviewer)] : []),
    ];
    return {
      agents: sameAgents(workstream.team.agents, nextAgents) ? workstream.team.agents : nextAgents,
      access: choice.access,
      auto: null,
      mode: 'custom',
    };
  }
  const auto = choice.auto ?? {lead: null, workers: null, reviewer: null, speed: 'balanced'};
  let changed = false;
  let agents = workstream.team.agents.map(agent => {
    const chosen = agent.role === 'lead' ? auto.lead
      : agent.role === 'worker' ? auto.workers
      : auto.reviewer;
    if (!chosen || chosen === agent.provider) return agent;
    changed = true;
    const provider = providerOf(chosen);
    return {
      ...agent,
      provider: chosen,
      name: provider?.agent ?? agent.name,
      model: provider?.models[0]?.id ?? 'default',
    };
  });
  if (!agents.some(agent => agent.role === 'worker')) {
    changed = true;
    const workerId = auto.workers
      ?? providers.find(item => item.signedIn && item.id !== 'claude')?.id
      ?? providers.find(item => item.signedIn)?.id
      ?? 'claude';
    const provider = providerOf(workerId);
    agents = [...agents, {
      handle: 'worker-1',
      role: 'worker',
      name: provider?.agent ?? workerId,
      provider: workerId,
      model: provider?.models[0]?.id ?? 'default',
      effort: 'default',
    }];
  }
  if (!agents.some(agent => agent.role === 'reviewer')) {
    changed = true;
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
  const saved = workstream.team.mode !== 'custom' ? (workstream.team.saved ?? undefined) : seatsFromAgents(workstream.team.agents);
  return {agents: changed ? agents : workstream.team.agents, access: choice.access, auto, mode: 'auto', ...(saved ? {saved} : null)};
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
  if (a.access !== b.access || a.mode !== b.mode || !!a.auto !== !!b.auto) return false;
  if (a.auto && b.auto && (a.auto.lead !== b.auto.lead || a.auto.workers !== b.auto.workers || a.auto.reviewer !== b.auto.reviewer || a.auto.speed !== b.auto.speed)) {
    return false;
  }
  if (!sameSaved(a.saved, b.saved)) return false;
  return sameAgents(a.agents, b.agents);
}

function sameContext(a: ContextUsage | null | undefined, b: ContextUsage | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return a.used === b.used && a.window === b.window && a.cached === b.cached && a.compacting === b.compacting && a.hasSession === b.hasSession;
}

function sameLanding(a: Landing | null | undefined, b: Landing | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return a.status === b.status
    && a.runId === b.runId
    && a.branch === b.branch
    && a.baseBranch === b.baseBranch
    && a.remoteLabel === b.remoteLabel
    && a.filesChanged === b.filesChanged
    && a.insertions === b.insertions
    && a.deletions === b.deletions
    && a.error === b.error;
}

function sameOptionalTeam(a: Team | null | undefined, b: Team | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return sameTeam(a, b);
}

function sameWorkstream(a: Workstream, b: Workstream): boolean {
  return a.id === b.id
    && a.folderId === b.folderId
    && a.name === b.name
    && a.working === b.working
    && a.unread === b.unread
    && a.waiting === b.waiting
    && a.repliedAt === b.repliedAt
    && sameContext(a.context, b.context)
    && sameLanding(a.landing, b.landing)
    && sameTeam(a.team, b.team)
    && sameOptionalTeam(a.pendingTeam, b.pendingTeam);
}

function sameSettings(a: Settings, b: Settings): boolean {
  if (a === b) return true;
  if (a.theme !== b.theme || a.sendWithEnter !== b.sendWithEnter || a.reviewRounds !== b.reviewRounds
    || a.maxWorkers !== b.maxWorkers || a.access !== b.access || a.checkUpdates !== b.checkUpdates
    || a.userName !== b.userName || a.composerWidth !== b.composerWidth || a.panelWidth !== b.panelWidth
    || a.sidebarWidth !== b.sidebarWidth || a.showContext !== b.showContext || a.keepAwake !== b.keepAwake
    || a.worktrees !== b.worktrees || a.reviewCadence !== b.reviewCadence || a.landingMode !== b.landingMode
    || a.expert !== b.expert || a.autoNewTopic !== b.autoNewTopic || a.autoNewTopicDirect !== b.autoNewTopicDirect
    || a.bringChatOnSwitch !== b.bringChatOnSwitch || a.queueMessages !== b.queueMessages) {
    return false;
  }
  if (a.copyIgnored.length !== b.copyIgnored.length || a.copyIgnored.some((item, i) => item !== b.copyIgnored[i])) {
    return false;
  }
  const ab = a.browser, bb = b.browser;
  if (ab.enabled !== bb.enabled || ab.claude !== bb.claude || ab.codex !== bb.codex
    || ab.antigravity !== bb.antigravity || ab.grok !== bb.grok) {
    return false;
  }
  const ae = Object.keys(a.efforts), be = Object.keys(b.efforts);
  if (ae.length !== be.length || ae.some(key => a.efforts[key] !== b.efforts[key])) return false;
  const ak = Object.keys(a.shortcuts), bk = Object.keys(b.shortcuts);
  if (ak.length !== bk.length) return false;
  for (let i = 0; i < ak.length; i++) {
    const key = ak[i];
    if (a.shortcuts[key] !== b.shortcuts[key]) return false;
  }
  return true;
}

function sameMessageList(a: Message[], b: Message[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].id !== b[i].id || a[i].body !== b[i].body || a[i].verdict !== b[i].verdict) return false;
  }
  return true;
}

function sameActivityMap(a: Record<string, Activity>, b: Record<string, Activity>): boolean {
  const ak = Object.keys(a), bk = Object.keys(b);
  if (ak.length !== bk.length) return false;
  for (let i = 0; i < ak.length; i++) {
    const key = ak[i];
    if (!b[key] || a[key].working !== b[key].working || a[key].workstreamId !== b[key].workstreamId) return false;
  }
  return true;
}

function stabilizeSnapshot(prev: Snapshot | null, next: Snapshot): Snapshot {
  if (!prev) return next;
  let sameList = prev.workstreams.length === next.workstreams.length;
  const byId = new Map<string, Workstream>();
  for (const ws of prev.workstreams) byId.set(ws.id, ws);
  let reusedAny = false;
  const workstreams = next.workstreams.map((ws, index) => {
    const old = byId.get(ws.id);
    if (!old) {
      sameList = false;
      return ws;
    }
    if (sameWorkstream(old, ws)) {
      reusedAny = true;
      if (prev.workstreams[index] !== old) sameList = false;
      return old;
    }
    sameList = false;
    if (sameAgents(old.team.agents, ws.team.agents)) {
      reusedAny = true;
      return {...ws, team: {...ws.team, agents: old.team.agents}};
    }
    return ws;
  });
  const settings = sameSettings(prev.settings, next.settings) ? prev.settings : next.settings;
  if (!sameList && !reusedAny && settings === next.settings) return next;
  return {
    ...next,
    workstreams: sameList ? prev.workstreams : workstreams,
    settings,
  };
}

const EMPTY_MESSAGES: Message[] = [];
const EMPTY_ACTIVITY: Record<string, Activity> = {};

/**
 * The engine as the interface sees it: the latest snapshot, up to two open workstreams' chats and live agent
 * activity (for side-by-side split view), and every action the screens take. One instance, at the root.
 */
export function useEngine(props: EngineProps | undefined) {
  const engine = useMemo(() => (props ? new Engine(props.url, props.key) : null), [props?.url, props?.key]);
  const [status, setStatus] = useState<EngineStatus>('connecting');
  /** How often everything was asked for again: what is on screen from before may have gaps. */
  const [reloads, setReloads] = useState(0);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [openId, setOpenId] = useState<string | null>(null);
  /** Optional second workstream open beside the primary pane in split view. */
  const [secondaryId, setSecondaryId] = useState<string | null>(null);
  /** The folder on screen; it can have no workstream yet. */
  const [folderId, setFolderId] = useState<string | null>(null);
  /** Home is on screen: no workstream is open, so nothing is read by being looked at. */
  const [home, setHome] = useState(false);
  const [messagesById, setMessagesById] = useState<Record<string, Message[]>>({});
  const [loadingById, setLoadingById] = useState<Record<string, boolean>>({});
  const [activityById, setActivityById] = useState<Record<string, Record<string, Activity>>>({});
  /** Live context-window updates per workstream, kept separate from `snapshot` so token ticks do not re-render the app. */
  const [liveContexts, setLiveContexts] = useState<Record<string, ContextUsage>>({});
  const [error, setError] = useState<string | null>(null);
  /** Settings changed on screen that the engine has not confirmed yet, each with the change that set it. */
  const [pending, setPending] = useState<{values: Partial<Settings>; tickets: Partial<Record<keyof Settings, number>>}>({values: {}, tickets: {}});
  /** Workstream teams changed on screen that the engine has not confirmed yet, keyed by workstream id. */
  const [pendingTeams, setPendingTeams] = useState<Record<string, {choice: TeamChoice; ticket: number}>>({});
  const pendingTeamsRef = useRef<Record<string, {choice: TeamChoice; ticket: number}>>({});
  pendingTeamsRef.current = pendingTeams;
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [teamError, setTeamError] = useState<string | null>(null);
  /** Cached plugins, connectors, and skills per provider, kept warm from the engine's staggered background preload. */
  const [extensionsByProvider, setExtensionsByProvider] = useState<Partial<Record<ProviderId, Extensions>>>({});
  const extensionsRef = useRef<Partial<Record<ProviderId, Extensions>>>({});
  const settingTicket = useRef(0);
  const teamTicket = useRef(0);
  const latestTeamTickets = useRef<Record<string, number>>({});
  const openRef = useRef<string | null>(null);
  const secondaryRef = useRef<string | null>(null);
  const homeRef = useRef(false);
  const folderRef = useRef<string | null>(null);
  const snapshotRef = useRef<Snapshot | null>(null);
  /** The workstream last open in each folder, which its square on the rail opens again. */
  const lastIn = useRef<Record<string, string>>({});
  const openTicketSeq = useRef(0);
  const openTicketByIdRef = useRef<Map<string, number>>(new Map());
  /** Recently opened workstreams kept in memory for instant switching while `workstreams.open` refreshes in the background. */
  const messagesCacheRef = useRef<Map<string, Message[]>>(new Map());
  /** Messages received over WebSocket while `workstreams.open` is in flight so the open response never drops live arrivals. */
  const inFlightByIdRef = useRef<Map<string, Message[]>>(new Map());
  /** Bounded LRU cache of fetched agent step pages, keyed by `workstreamId:runId:handle`. */
  const stepsCacheRef = useRef<Map<string, CachedSteps>>(new Map());
  /** The agent logs on screen, whose live steps this socket hears: counted, as the chat and the panel can show one log at once, and re-applied across reconnects. */
  const watchedStepsRef = useRef<Map<string, {target: {workstreamId: string; runId: string; handle: string}; count: number}>>(new Map());

  const isPaneOpen = (id: string) => id === openRef.current || id === secondaryRef.current;

  const rememberMessages = useCallback((id: string, list: Message[]) => {
    const cache = messagesCacheRef.current;
    cache.delete(id);
    cache.set(id, list);
    if (cache.size > MAX_MESSAGE_CACHE) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) cache.delete(oldest);
    }
  }, []);

  const cacheSteps = useCallback((runId: string, handle: string, steps: Step[], hasMore: boolean, workstreamId?: string) => {
    const id = workstreamId ?? openRef.current;
    if (!id) return;
    const key = stepCacheKey(id, runId, handle);
    const cache = stepsCacheRef.current;
    cache.delete(key);
    cache.set(key, {steps, hasMore});
    if (cache.size > MAX_STEP_CACHE) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) cache.delete(oldest);
    }
  }, []);

  const cachedSteps = useCallback((runId: string, handle: string, workstreamId?: string): CachedSteps | null => {
    const id = workstreamId ?? openRef.current;
    if (!id) return null;
    const key = stepCacheKey(id, runId, handle);
    const hit = stepsCacheRef.current.get(key);
    if (!hit) return null;
    // Refresh LRU recency.
    stepsCacheRef.current.delete(key);
    stepsCacheRef.current.set(key, hit);
    return hit;
  }, []);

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

  const loadWorkstream = useCallback((id: string, setCurrent: boolean) => {
    const ticket = ++openTicketSeq.current;
    openTicketByIdRef.current.set(id, ticket);
    inFlightByIdRef.current.set(id, []);
    const cached = messagesCacheRef.current.get(id);
    if (cached) {
      setMessagesById(prev => (prev[id] === cached ? prev : {...prev, [id]: cached}));
    } else {
      setMessagesById(prev => (prev[id] ? prev : {...prev, [id]: EMPTY_MESSAGES}));
    }
    setLoadingById(prev => (prev[id] === !cached ? prev : {...prev, [id]: !cached}));
    call('workstreams.open', {id, includeLast: false, setCurrent}).then(result => {
      if (openTicketByIdRef.current.get(id) !== ticket) return;
      if (!isPaneOpen(id)) return;
      const inFlight = inFlightByIdRef.current.get(id) ?? [];
      inFlightByIdRef.current.set(id, []);
      const merged = mergeMessages(result.messages, inFlight);
      setMessagesById(prev => {
        const currentList = prev[id] ?? EMPTY_MESSAGES;
        if (sameMessageList(currentList, merged)) return prev;
        rememberMessages(id, merged);
        return {...prev, [id]: merged};
      });
      keepNotes(id, result.activity);
      const nextActivity = Object.fromEntries(result.activity.map(item => [item.handle, item]));
      setActivityById(prev => {
        const currentAct = prev[id] ?? EMPTY_ACTIVITY;
        if (sameActivityMap(currentAct, nextActivity)) return prev;
        return {...prev, [id]: nextActivity};
      });
      setLoadingById(prev => (!prev[id] ? prev : {...prev, [id]: false}));
    }, cause => {
      if (openTicketByIdRef.current.get(id) === ticket) {
        setLoadingById(prev => (!prev[id] ? prev : {...prev, [id]: false}));
      }
      fail(cause);
    });
  }, [call, fail, rememberMessages]);

  const open = useCallback((id: string | null) => {
    if (id) { homeRef.current = false; setHome(false); }
    openRef.current = id;
    setOpenId(id);
    if (id && secondaryRef.current === id) {
      secondaryRef.current = null;
      setSecondaryId(null);
    }
    if (!id) return;
    const workstream = snapshotRef.current?.workstreams.find(item => item.id === id);
    if (workstream) { folderRef.current = workstream.folderId; setFolderId(workstream.folderId); lastIn.current[workstream.folderId] = id; }
    loadWorkstream(id, true);
  }, [loadWorkstream]);

  const openSecondary = useCallback((id: string | null) => {
    if (!id || id === openRef.current) {
      secondaryRef.current = null;
      setSecondaryId(null);
      return;
    }
    homeRef.current = false;
    setHome(false);
    secondaryRef.current = id;
    setSecondaryId(id);
    loadWorkstream(id, false);
  }, [loadWorkstream]);

  const setSplit = useCallback((nextPrimary: string | null, nextSecondary: string | null) => {
    const resolvedSecondary = nextSecondary && nextSecondary !== nextPrimary ? nextSecondary : null;
    if (nextPrimary) { homeRef.current = false; setHome(false); }
    const prevPrimary = openRef.current;
    const prevSecondary = secondaryRef.current;
    openRef.current = nextPrimary;
    secondaryRef.current = resolvedSecondary;
    setOpenId(nextPrimary);
    setSecondaryId(resolvedSecondary);
    if (nextPrimary) {
      const ws = snapshotRef.current?.workstreams.find(item => item.id === nextPrimary);
      if (ws) { folderRef.current = ws.folderId; setFolderId(ws.folderId); lastIn.current[ws.folderId] = nextPrimary; }
      if (nextPrimary !== prevPrimary || !messagesCacheRef.current.has(nextPrimary)) {
        loadWorkstream(nextPrimary, true);
      }
    }
    if (resolvedSecondary && (resolvedSecondary !== prevSecondary || !messagesCacheRef.current.has(resolvedSecondary))) {
      loadWorkstream(resolvedSecondary, false);
    }
  }, [loadWorkstream]);

  const accept = useCallback((incoming: Snapshot) => {
    const next = stabilizeSnapshot(snapshotRef.current, incoming);
    const liveIds = new Set(next.workstreams.map(item => item.id));
    hydrateDrafts(next.drafts, liveIds);
    snapshotRef.current = next;
    setSnapshot(next);
    setLiveContexts(prev => (Object.keys(prev).length ? {} : prev));
    for (const cachedId of Array.from(messagesCacheRef.current.keys())) {
      if (!liveIds.has(cachedId)) messagesCacheRef.current.delete(cachedId);
    }
    setMessagesById(prev => {
      let pruned = false;
      for (const id of Object.keys(prev)) if (!liveIds.has(id)) pruned = true;
      if (!pruned) return prev;
      const keep: Record<string, Message[]> = {};
      for (const [id, list] of Object.entries(prev)) if (liveIds.has(id)) keep[id] = list;
      return keep;
    });
    setActivityById(prev => {
      let pruned = false;
      for (const id of Object.keys(prev)) if (!liveIds.has(id)) pruned = true;
      if (!pruned) return prev;
      const keep: Record<string, Record<string, Activity>> = {};
      for (const [id, act] of Object.entries(prev)) if (liveIds.has(id)) keep[id] = act;
      return keep;
    });
    const reconciledSecondary = reconcileSplit(openRef.current, secondaryRef.current, liveIds);
    if (reconciledSecondary !== secondaryRef.current) {
      secondaryRef.current = reconciledSecondary;
      setSecondaryId(reconciledSecondary);
    }
    if (homeRef.current) return;
    const current = openRef.current;
    if (current && liveIds.has(current)) return;
    // If primary was deleted while split, promote the surviving secondary pane instead of jumping elsewhere.
    const survivingSecondary = secondaryRef.current && liveIds.has(secondaryRef.current) ? secondaryRef.current : null;
    if (survivingSecondary) {
      setSplit(survivingSecondary, null);
      return;
    }
    const folder = folderRef.current && next.folders.some(item => item.id === folderRef.current) ? folderRef.current : null;
    const target = fallback(next, folder);
    if (!target) {
      const keep = folder ?? next.folders[0]?.id ?? null;
      folderRef.current = keep; setFolderId(keep);
    }
    if (target !== current) open(target);
  }, [open, setSplit]);

  const acceptWorkstream = useCallback((updated: Workstream, fromPendingTicket?: number) => {
    const current = snapshotRef.current;
    if (!current) return;
    const index = current.workstreams.findIndex(item => item.id === updated.id);
    if (index < 0) return;
    const prev = current.workstreams[index];
    // Ignore stale broadcast team updates while a newer `workstreams.setTeam` RPC is still in flight.
    const pendingTeam = pendingTeamsRef.current[updated.id];
    const keepTeam = pendingTeam && pendingTeam.ticket !== fromPendingTicket;
    const incoming: Workstream = keepTeam
      ? {...updated, team: prev.team, ...(updated.working ? {pendingTeam: prev.pendingTeam} : {pendingTeam: null})}
      : updated;
    if (sameWorkstream(prev, incoming)) return;
    const merged: Workstream = sameAgents(prev.team.agents, incoming.team.agents)
      ? {...incoming, team: {...incoming.team, agents: prev.team.agents}}
      : incoming;
    const workstreams = current.workstreams.slice();
    workstreams[index] = merged;
    const next = {...current, workstreams};
    snapshotRef.current = next;
    setSnapshot(next);
  }, []);

  const acceptSettings = useCallback((nextSettings: Settings) => {
    const current = snapshotRef.current;
    if (!current || sameSettings(current.settings, nextSettings)) return;
    const next = {...current, settings: nextSettings};
    snapshotRef.current = next;
    setSnapshot(next);
  }, []);

  useEffect(() => {
    if (!settingsError) return;
    const timer = setTimeout(() => setSettingsError(null), 6000);
    return () => clearTimeout(timer);
  }, [settingsError]);
  useEffect(() => {
    if (!teamError) return;
    const timer = setTimeout(() => setTeamError(null), 6000);
    return () => clearTimeout(timer);
  }, [teamError]);

  useEffect(() => {
    if (!engine) return;
    configureDraftSaver((id, body) => engine.call('workstreams.setDraft', {id, body}));
    const offBlur = onWindowBlur(() => { void flushDrafts(); });
    const offQuit = onWillTerminate(() => flushDrafts());
    extensionsRef.current = {};
    latestTeamTickets.current = {};
    setExtensionsByProvider({});
    setPendingTeams({});
    /** Everything on screen again: after a reconnect, and when the engine says this window missed events. */
    const reload = () => {
      const shownPrimary = openRef.current;
      const shownSecondary = secondaryRef.current;
      stepsCacheRef.current.clear();
      setReloads(count => count + 1);
      // Enable server-side step filtering immediately so unwatched runs send zero step traffic over the socket.
      engine.call('steps.watch', {targets: Array.from(watchedStepsRef.current.values(), entry => entry.target)}).catch(() => undefined);
      engine.call('snapshot', {}).then(result => {
        accept(result);
        if (shownPrimary && shownPrimary === openRef.current) loadWorkstream(shownPrimary, true);
        if (shownSecondary && shownSecondary === secondaryRef.current) loadWorkstream(shownSecondary, false);
      }, fail);
    };
    const offs = [
      engine.onStatus(next => {
        setStatus(next);
        if (next === 'open') reload();
      }),
      engine.onBehind(reload),
      engine.on('snapshot', accept),
      engine.on('workstream', updated => acceptWorkstream(updated)),
      engine.on('settings', acceptSettings),
      engine.on('extensions', keepExtensions),
      engine.on('message', message => {
        const wsId = message.workstreamId;
        const cached = messagesCacheRef.current.get(wsId);
        if (cached) rememberMessages(wsId, appendMessage(cached, message));
        if (wsId !== openRef.current && wsId !== secondaryRef.current) return;
        const bucket = inFlightByIdRef.current.get(wsId);
        if (bucket) bucket.push(message);
        else inFlightByIdRef.current.set(wsId, [message]);
        setMessagesById(prev => {
          const list = prev[wsId] ?? EMPTY_MESSAGES;
          const next = appendMessage(list, message);
          if (next === list) return prev;
          rememberMessages(wsId, next);
          return {...prev, [wsId]: next};
        });
        if (message.main && message.from !== 'user') engine.call('workstreams.read', {id: wsId}).catch(() => undefined);
      }),
      engine.on('step', step => {
        const key = stepCacheKey(step.workstreamId, step.runId, step.handle);
        const entry = stepsCacheRef.current.get(key);
        if (!entry || entry.steps.some(item => item.id === step.id)) return;
        stepsCacheRef.current.set(key, {steps: [...entry.steps, step], hasMore: entry.hasMore});
      }),
      engine.on('activity', item => {
        const wsId = item.workstreamId;
        tellNote(wsId, item);
        if (wsId !== openRef.current && wsId !== secondaryRef.current) return;
        setActivityById(prev => {
          const map = prev[wsId] ?? EMPTY_ACTIVITY;
          const existing = map[item.handle];
          if (existing && existing.working === item.working) return prev;
          return {...prev, [wsId]: {...map, [item.handle]: item}};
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
    return () => {
      offBlur();
      offQuit();
      void flushDrafts();
      configureDraftSaver(null);
      offs.forEach(off => off());
      engine.close();
    };
  }, [engine, accept, acceptWorkstream, acceptSettings, loadWorkstream, fail, keepExtensions, rememberMessages]);

  /** Asks for the snapshot after a change, in case the engine's own push is still on its way. */
  const refresh = useCallback(() => call('snapshot', {}).then(accept, fail), [call, accept, fail]);

  const effectiveSnapshot = useMemo<Snapshot | null>(() => {
    if (!snapshot || !Object.keys(pendingTeams).length) return snapshot;
    return {
      ...snapshot,
      workstreams: snapshot.workstreams.map(item => {
        const pendingTeam = pendingTeams[item.id];
        if (!pendingTeam) return item;
        if (item.working) {
          const base = item.pendingTeam ? {...item, team: item.pendingTeam} : item;
          return {...item, pendingTeam: optimisticTeam(base, pendingTeam.choice, snapshot.providers)};
        }
        return {...item, team: optimisticTeam(item, pendingTeam.choice, snapshot.providers)};
      }),
    };
  }, [snapshot, pendingTeams]);

  const workstreams = effectiveSnapshot?.workstreams ?? [];
  const workstream: Workstream | null = workstreams.find(item => item.id === openId) ?? null;
  const secondaryWorkstream: Workstream | null = secondaryId && secondaryId !== openId
    ? (workstreams.find(item => item.id === secondaryId) ?? null)
    : null;
  const leadContext: ContextUsage | null = (openId ? liveContexts[openId] : undefined) ?? workstream?.context ?? null;
  const folder = effectiveSnapshot?.folders.find(item => item.id === (workstream?.folderId ?? folderId)) ?? null;
  const messages = openId ? (messagesById[openId] ?? EMPTY_MESSAGES) : EMPTY_MESSAGES;
  const loadingMessages = openId ? !!loadingById[openId] : false;
  const activity = openId ? (activityById[openId] ?? EMPTY_ACTIVITY) : EMPTY_ACTIVITY;

  const actions = useMemo(() => ({
    open,
    openSecondary,
    setSplit,
    /** Shows Home, with no workstream open. */
    goHome() {
      homeRef.current = true; setHome(true);
      secondaryRef.current = null; setSecondaryId(null);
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
    markRead(id: string) { call('workstreams.read', {id}).catch(fail); },
    send(body: string, images?: ImageAttachment[], workstreamId?: string) {
      const id = workstreamId ?? openRef.current;
      if (!id) return;
      call('send', images?.length ? {workstreamId: id, body, images} : {workstreamId: id, body}).then(message => {
        if (id === openRef.current || id === secondaryRef.current) {
          const bucket = inFlightByIdRef.current.get(id);
          if (bucket) bucket.push(message);
          else inFlightByIdRef.current.set(id, [message]);
          setMessagesById(prev => {
            const list = prev[id] ?? EMPTY_MESSAGES;
            const next = appendMessage(list, message);
            if (next === list) return prev;
            rememberMessages(id, next);
            return {...prev, [id]: next};
          });
        }
      }, fail);
    },
    readImage(path: string): Promise<string> { return call('images.read', {path}); },
    stop(workstreamId?: string) {
      const id = workstreamId ?? openRef.current;
      if (!id) return;
      call('stop', {workstreamId: id}).then(() => {
        if (id === openRef.current || id === secondaryRef.current) {
          setActivityById(prev => (prev[id] && Object.keys(prev[id]).length ? {...prev, [id]: EMPTY_ACTIVITY} : prev));
        }
        refresh();
      }, fail);
    },
    /** Everything one agent did in a run of a workstream, oldest first (optionally paginated from the tail). */
    loadSteps(runId: string, handle: string, options?: {limit?: number; beforeId?: number}, workstreamId?: string): Promise<Step[]> {
      const id = workstreamId ?? openRef.current;
      if (!id) return Promise.resolve([]);
      return call('steps', {
        workstreamId: id,
        runId,
        handle,
        ...(options?.limit !== undefined ? {limit: options.limit} : null),
        ...(options?.beforeId !== undefined ? {beforeId: options.beforeId} : null),
      });
    },
    cachedSteps,
    cacheSteps,
    /** Has the engine stream one agent log's live steps to this socket, until what it returns is called. */
    watchSteps(target: StepWatchTarget, workstreamId?: string): () => void {
      const id = workstreamId ?? openRef.current;
      if (!id) return () => undefined;
      const watched = watchedStepsRef.current;
      const key = stepCacheKey(id, target.runId, target.handle);
      const tell = () => { engine?.call('steps.watch', {targets: Array.from(watched.values(), entry => entry.target)}).catch(() => undefined); };
      const entry = watched.get(key);
      if (entry) entry.count++;
      else {
        watched.set(key, {target: {workstreamId: id, runId: target.runId, handle: target.handle}, count: 1});
        tell();
      }
      let watching = true;
      return () => {
        if (!watching) return;
        watching = false;
        const now = watched.get(key);
        if (!now || --now.count > 0) return;
        watched.delete(key);
        tell();
      };
    },
    /** Calls `heard` with each thing an agent does from now on. Returns what stops it. */
    onStep(heard: (step: Step) => void): () => void { return engine ? engine.on('step', heard) : () => undefined; },
    onExtensions(heard: (listed: Extensions) => void): () => void { return engine ? engine.on('extensions', heard) : () => undefined; },
    async createWorkstream(folder: string, name: string) {
      try {
        const created = await call('workstreams.create', {folderId: folder, name});
        await refresh();
        open(created.id);
        return created.id;
      } catch (cause) {
        fail(cause);
        return null;
      }
    },
    renameWorkstream(id: string, name: string) { call('workstreams.rename', {id, name}).catch(fail); },
    removeWorkstream(id: string) { call('workstreams.remove', {id}).then(refresh, fail); },
    setTeam(id: string, team: TeamChoice) {
      const ticket = ++teamTicket.current;
      latestTeamTickets.current[id] = ticket;
      setTeamError(null);
      const entry = {choice: team, ticket};
      pendingTeamsRef.current = {...pendingTeamsRef.current, [id]: entry};
      setPendingTeams(state => ({...state, [id]: entry}));
      const clearPending = () => {
        if (pendingTeamsRef.current[id]?.ticket === ticket) {
          const next = {...pendingTeamsRef.current};
          delete next[id];
          pendingTeamsRef.current = next;
        }
        setPendingTeams(state => {
          if (state[id]?.ticket !== ticket) return state;
          const next = {...state};
          delete next[id];
          return next;
        });
      };
      call('workstreams.setTeam', {id, team}).then(updated => {
        if (latestTeamTickets.current[id] === ticket) {
          acceptWorkstream(updated, ticket);
        }
        clearPending();
      }, cause => {
        clearPending();
        setTeamError(cause instanceof Error ? cause.message : String(cause));
      });
    },
    compactSession(id: string) {
      call('workstreams.compact', {id}).catch(fail);
    },
    newSession(id: string) {
      call('workstreams.newSession', {id}).catch(fail);
    },
    land(id: string, action: LandingAction) {
      return call('workstreams.land', {id, action}).then(ws => { acceptWorkstream(ws); return ws; }, cause => { fail(cause); throw cause; });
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
    readFile(folderId: string, path: string, workstreamId?: string) {
      return call('files.read', workstreamId ? {folderId, path, workstreamId} : {folderId, path});
    },
    /** Reads the markdown body of a single skill or command on demand. */
    readSkill(path: string) { return call('skills.read', {path}); },
    dismissError() { setError(null); },
    dismissTeamError() { setTeamError(null); },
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
        let changed = false;
        const values = {...state.values}, tickets = {...state.tickets};
        keys.forEach(key => {
          if (tickets[key] === ticket) {
            delete values[key];
            delete tickets[key];
            changed = true;
          }
        });
        return changed ? {values, tickets} : state;
      });
      call('settings.set', change).then(nextSettings => {
        acceptSettings(nextSettings);
        settle();
      }, cause => {
        settle();
        setSettingsError(cause instanceof Error ? cause.message : String(cause));
      });
    },
  }), [engine, open, openSecondary, setSplit, call, fail, accept, acceptWorkstream, acceptSettings, refresh, keepExtensions, rememberMessages, cachedSteps, cacheSteps]);

  const settings = useMemo<Settings>(() => ({
    ...DEFAULT_SETTINGS,
    ...snapshot?.settings,
    ...pending.values,
    browser: {...DEFAULT_SETTINGS.browser, ...snapshot?.settings?.browser, ...pending.values.browser},
  }), [snapshot?.settings, pending.values]);

  return {
    engine: !!engine,
    status,
    snapshot: effectiveSnapshot,
    home,
    workstream,
    secondaryWorkstream,
    leadContext,
    liveContexts,
    folder,
    messages,
    loadingMessages,
    activity,
    messagesById,
    loadingById,
    activityById,
    error,
    teamError,
    settings,
    settingsError,
    reloads,
    extensionsByProvider,
    actions,
  };
}

export type EngineApi = ReturnType<typeof useEngine>;
export type Actions = EngineApi['actions'];
