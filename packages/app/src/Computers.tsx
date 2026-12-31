import React, {memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {staysAwake} from './attention';
import {DEFAULT_SETTINGS} from './defaultSettings';
import {Engine, type EngineLink} from './engine';
import {wordsOf} from './engineState';
import {defaultName, deviceName, environmentPresence, namedAfter, serverMayAnswer, serverSetup, serverVersionDiffers, type EnvironmentPresence} from './environments';
import {Frame} from './Frame';
import {installDesktopRandom, macos, onNotificationClick, onOnline, onReturn, setKeepAwake, windows, type NotificationTarget} from './host';
import {chooseNotices} from './notify';
import type {Browse, Environment, Provider, ProviderId, Settings} from './protocol';
import {newPairing, readPairing, RemoteEngine, type RemoteState, type StoredPairing} from './remote/client';
import type {Pairing} from './remote/pairing';
import {useLinkState} from './remote/useLinkState';
import {ServerPromptDialog} from './ServerPrompt';
import {ThemeProvider} from './theme';
import type {ServerUpdater} from './UpdateSettings';
import {useEngine, useEnvironments, type EngineApi, type EngineProps, type EnvironmentsApi} from './useEngine';
import {Window} from './Window';

/** The other computers the window can show, and what can be done with them. */
export type Switcher = {
  list: Environment[];
  /** The ids of those connected in this session. */
  connected: string[];
  presence: Partial<Record<string, EnvironmentPresence>>;
  /** Servers that run another version than this computer. */
  outdated: Partial<Record<string, boolean>>;
  /** The one on screen; null is this computer. */
  open: string | null;
  onOpen: (id: string | null) => void;
  /** Both say why it could not be added, or null. */
  add: (pairing: Pairing, name: string) => Promise<string | null>;
  addServer: (ssh: string, name: string, identity: string) => Promise<string | null>;
  resolveHost: (host: string) => Promise<string | null>;
  browse: (path?: string, files?: boolean) => Promise<Browse>;
  rename: (id: string, name: string) => void;
  connect: (id: string, on: boolean) => void;
  remove: (id: string) => void;
};

/** A connection to another computer. `server`, for one over SSH: how often CLIs were set up there, and its update. */
type Reached = {api: EngineApi; state: RemoteState; resume: () => void; server?: {setup: number; update: ServerUpdater}};

/** Another computer on screen. `pending` until its connection has begun; `here`, this computer's settings. */
export type Elsewhere = Omit<Reached, 'api'> & {name: string; ssh: boolean; pending: boolean; fullControl: boolean; here: Settings | null};

const CONNECTING: RemoteState = {kind: 'connecting'};
const NOT_YET: Pick<Elsewhere, 'state' | 'resume' | 'pending'> = {state: CONNECTING, resume: () => undefined, pending: true};

/** Calls `wake` when the person comes back to the window, and when the network does. */
function useWake(wake: (() => void) | null) {
  useEffect(() => {
    if (!wake) return;
    const offs = [onReturn(wake), onOnline(wake)];
    return () => offs.forEach(off => off());
  }, [wake]);
}

/** Of this computer's own, whichever is on screen: its agents keep it awake, and its notifications. */
function useHost({settings, snapshot}: EngineApi) {
  const awake = staysAwake(settings.keepAwake, snapshot?.channels);
  useEffect(() => { setKeepAwake(awake); }, [awake]);
  const notices = settings.notifications;
  useEffect(() => { chooseNotices(notices); }, [notices]);
}

/** The computers a link is kept to: a server over SSH, or one paired whose pairing can be read. */
type Link = {environment: Environment; pairing: StoredPairing | null};
function linksOf(environments: Environment[], canPair: boolean): Link[] {
  return environments.flatMap((environment): Link[] => {
    if (environment.ssh) return [{environment, pairing: null}];
    const pairing = canPair ? readPairing(environment.pairing) : null;
    return pairing ? [{environment, pairing}] : [];
  });
}

/** How each other computer stands, and which servers run another version than this one. */
function standing(environments: Environment[], wanted: string[], reached: Partial<Record<string, Reached>>, version: string): Pick<Switcher, 'presence' | 'outdated'> {
  const presence: Switcher['presence'] = {}, outdated: Switcher['outdated'] = {};
  for (const {id, ssh} of environments) {
    const entry = reached[id];
    if (entry || wanted.includes(id)) presence[id] = entry ? environmentPresence(entry.state) : 'connecting';
    if (ssh && entry?.state.kind === 'ready') outdated[id] = serverVersionDiffers(entry.api.snapshot?.version, version);
  }
  return {presence, outdated};
}

/** The connection to the computer on screen; undefined while that is this one. */
function elsewhereOf(shown: Environment | null, entry: Reached | undefined, here: Settings | null): Elsewhere | undefined {
  return shown ? {
    ...(entry ? {...entry, pending: false} : NOT_YET), name: shown.name, ssh: !!shown.ssh, here, fullControl: entry?.state.computer?.role === 'computer',
  } : undefined;
}

/** What the sidebar's switcher shows and does. */
function useSwitcher(known: EnvironmentsApi, {wanted, reached, shownId, version, open, connect}: {
  wanted: string[]; reached: Partial<Record<string, Reached>>; shownId: string | null; version: string;
  open: Switcher['onOpen']; connect: Switcher['connect'];
}): Switcher {
  const {environments, addEnvironment, addServer, updateEnvironment, removeEnvironment} = known;
  return useMemo((): Switcher => {
    const added = async (id: () => Promise<string | undefined>) => {
      try {
        const made = await id();
        if (made) open(made);
        return null;
      } catch (cause) { return wordsOf(cause); }
    };
    return {
      list: environments, connected: wanted, ...standing(environments, wanted, reached, version), open: shownId, onOpen: open, connect,
      add: async (pairing, name) => installDesktopRandom() ?? added(async () => {
        const made = newPairing(pairing);
        await addEnvironment(name.trim() || defaultName(made), made);
        return made.pairingId;
      }),
      addServer: (ssh, name, identity) => added(async () => (await addServer(name.trim(), ssh, identity.trim())).at(-1)?.id),
      resolveHost: known.resolveEnvironmentHost, browse: known.browse,
      rename: (id, name) => { updateEnvironment(id, {name}).catch(() => undefined); },
      remove: id => { removeEnvironment(id).catch(() => undefined); },
    };
  }, [environments, wanted, reached, version, shownId, open, connect, addEnvironment, addServer, known.resolveEnvironmentHost, known.browse, updateEnvironment, removeEnvironment]);
}

/** This computer's theme; until its settings are there, the one the host started with. */
const themeOf = ({theme}: EngineProps, here: Settings | null) => ({theme: here?.theme ?? theme ?? DEFAULT_SETTINGS.theme, syncNative: !!here || !!theme});

/** The notification clicked, when it is of the computer on screen. */
const clickedOn = (envKey: string, clicked: NotificationTarget | null) => (clicked && (clicked.computer ?? envKey) === envKey ? clicked : null);

/**
 * This computer's engine, always connected, and the others'. Another computer has no link until the person opens it or
 * chooses Connect; from then on it stays connected behind the screen for this session, so switching back is instant,
 * until they choose Disconnect.
 */
export function Computers({engine, hasSettings}: {engine: EngineProps; hasSettings: boolean}) {
  // The website's demo, which has no Settings, has no other computers either.
  const known = useEnvironments(hasSettings ? engine : undefined);
  const {environments, questions} = known;
  const [openId, setOpenId] = useState<string | null>(null);
  const [wanted, setWanted] = useState<string[]>([]);
  const [reached, setReached] = useState<Partial<Record<string, Reached>>>({});
  const [clicked, setClicked] = useState<NotificationTarget | null>(null);
  const any = environments.length > 0;
  const randomError = useMemo(() => (any ? installDesktopRandom() : null), [any]);

  const links = useMemo(() => linksOf(environments.filter(item => wanted.includes(item.id)), !randomError), [environments, wanted, randomError]);
  const shown = links.find(link => link.environment.id === openId)?.environment ?? null;
  const shownId = shown?.id ?? null;

  const local = useEngine(engine, !shown, {computer: 'local'});
  const here = local.snapshot ? local.settings : null;
  useHost(local);

  const connect = useCallback((id: string, on: boolean) => {
    setWanted(ids => (on ? [...new Set([...ids, id])] : ids.filter(item => item !== id)));
    if (!on) setOpenId(open => (open === id ? null : open));
  }, []);
  const open = useCallback((id: string | null) => {
    if (id) connect(id, true);
    setOpenId(id);
  }, [connect]);
  // A click on a system notification switches to its computer; the window opens its chat or task once it is there.
  useEffect(() => onNotificationClick(target => {
    if (target.computer) open(target.computer === 'local' ? null : target.computer);
    setClicked(target);
  }), [open]);
  const onSeen = useCallback(() => setClicked(null), []);
  const onReport = useCallback((id: string, entry: Reached | null) => {
    setReached(({[id]: _gone, ...rest}) => (entry ? {...rest, [id]: entry} : rest));
  }, []);

  const switcher = useSwitcher(known, {wanted, reached, shownId, version: local.snapshot?.version ?? '', open, connect});
  const entry = shownId ? reached[shownId] : undefined;
  const elsewhere = useMemo(() => elsewhereOf(shown, entry, here), [shown, entry, here]);
  const question = questions.at(0);
  const envKey = shownId ?? 'local';

  return <ThemeProvider {...themeOf(engine, here)}><Frame>
    <Links links={links} shownId={shownId} local={local} known={known} onReport={onReport} />
    <Window envKey={envKey} api={entry?.api ?? local} homeApi={local} hasSettings={elsewhere?.fullControl ?? hasSettings}
      environments={hasSettings ? switcher : undefined} elsewhere={elsewhere}
      clicked={clickedOn(envKey, clicked)} onSeen={onSeen} />
    {question ? <ServerPromptDialog key={question.id} question={question} onAnswer={(answer, remember) => known.answerQuestion(question.id, answer, remember)} /> : null}
  </Frame></ThemeProvider>;
}

/** The links to the other computers, which draw nothing. */
function Links({links, shownId, local: {snapshot, settings}, known, onReport}: Pick<LinkProps, 'known' | 'onReport'> & {
  links: Link[]; shownId: string | null; local: EngineApi;
}) {
  const mine = snapshot?.looked ? snapshot.providers : undefined;
  return links.map(({environment, pairing}) => (pairing
    ? <PairedComputer key={environment.id} environment={environment} pairing={pairing} active={environment.id === shownId}
        userName={snapshot ? settings.userName : ''} known={known} onReport={onReport} />
    : <Server key={environment.id} environment={environment} active={environment.id === shownId}
        mine={mine} version={snapshot?.version ?? ''} known={known} onReport={onReport} />));
}

type LinkProps = {environment: Environment; active: boolean; known: EnvironmentsApi; onReport: (id: string, entry: Reached | null) => void};

/** The link to one paired computer, kept up behind the screen. It draws nothing. */
const PairedComputer = memo(function PairedComputer({environment, pairing, active, userName, known, onReport}: LinkProps & {pairing: StoredPairing; userName: string}) {
  const {id} = environment;
  const {updateEnvironment, resolveEnvironmentHost} = known;
  // One link as long as it is mounted: what it changes of the pairing is kept, but does not make another.
  const [link] = useState(() => new RemoteEngine({
    pairing, name: deviceName(userName, {macos, windows}), kind: 'computer', resolveHost: resolveEnvironmentHost,
    onPairing: updated => { if (updated) updateEnvironment(id, {pairing: updated}).catch(() => undefined); },
  }));
  const wake = useCallback(() => link.wake(), [link]);
  useWake(wake);
  useEffect(() => () => { link.close(); onReport(id, null); }, [link, id, onReport]);
  const state = useLinkState(link);
  // Opened again, it does not wait for the next try of a link that is down.
  const wasActive = useRef(active);
  useEffect(() => {
    if (active && !wasActive.current && link.state.kind !== 'ready') wake();
    wasActive.current = active;
  }, [active, link, wake]);
  const name = state.kind === 'ready' ? namedAfter(environment, state.computer?.name) : null;
  useEffect(() => { if (name) updateEnvironment(id, {name}).catch(() => undefined); }, [name, id, updateEnvironment]);
  const api = useEngine(useMemo(() => ({link}), [link]), active, {computer: id, name: environment.name});
  const resume = useCallback(() => {
    if (link.state.kind === 'paused' || link.state.kind === 'replaced') link.resume(); else wake();
  }, [link, wake]);
  useEffect(() => { onReport(id, {api, state, resume}); }, [onReport, id, api, state, resume]);
  return null;
});

/** The engine of a server not reached yet. */
const UNREACHED: EngineLink = {
  status: 'connecting', call: () => Promise.reject(new Error('The engine is not reachable.')),
  on: () => () => undefined, onBehind: () => () => undefined, onStatus: () => () => undefined, close: () => undefined,
};

/** The link to a server over SSH: this computer's engine sets it up and opens the tunnel, and the window talks to the
 * server's engine through it as to its own. Closing it closes the tunnel; the server's agents go on. Draws nothing. */
const Server = memo(function Server({environment, active, mine, version: localVersion, known, onReport}: LinkProps & {
  /** The CLIs on this computer, once its engine has looked. */
  mine: Provider[] | undefined;
  version: string;
}) {
  const {id, clis} = environment;
  const {connectServer, updateServer, disconnectServer, updateEnvironment} = known;
  const [at, setAt] = useState<{url: string; key: string} | null>(null);
  const [why, setWhy] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [update, setUpdate] = useState({updating: false, error: ''});
  const failed = useRef(0);
  const again = useCallback(() => setAttempt(count => count + 1), []);
  useEffect(() => {
    let live = true;
    setWhy(null);
    connectServer(id).then(found => { if (live) { failed.current = 0; setAt(found); } },
      cause => { if (live) { failed.current++; setWhy(wordsOf(cause)); } });
    return () => { live = false; };
  }, [connectServer, id, attempt]);
  useEffect(() => () => { disconnectServer(id); onReport(id, null); }, [disconnectServer, id, onReport]);
  // A server that did not answer may only be missing its network: tried again, sooner when the person or the network
  // comes back. One that refused, or a question the person cancelled, waits for them.
  const retrying = why !== null && serverMayAnswer(why);
  useWake(retrying ? again : null);
  useEffect(() => {
    if (!retrying) return;
    const timer = setTimeout(again, Math.min(5_000 * 2 ** (failed.current - 1), 60_000));
    return () => clearTimeout(timer);
  }, [retrying, again, attempt]);

  const url = at?.url, key = at?.key;
  const engine = useMemo(() => (url && key ? new Engine(url, key) : null), [url, key]);
  const link = engine ?? UNREACHED;
  useEffect(() => () => link.close(), [link]);
  useWake(useMemo(() => engine && (() => engine.wake()), [engine]));
  const status = useSyncExternalStore(useCallback(changed => link.onStatus(changed), [link]), () => link.status);
  const api = useEngine(useMemo(() => ({link}), [link]), active, {computer: id, name: environment.name});
  const version = api.snapshot?.version ?? '';
  const state = useMemo((): RemoteState => {
    if (why) return {kind: 'failed', message: why};
    return status === 'open' ? {kind: 'ready', computer: {name: environment.name, version, role: 'computer'}} : CONNECTING;
  }, [why, status, environment.name, version]);
  const onUpdate = useCallback(() => {
    setUpdate({updating: true, error: ''});
    updateServer(id).then(found => {
      setWhy(null);
      setAt(found);
      setUpdate({updating: false, error: ''});
    }, cause => setUpdate({updating: false, error: wordsOf(cause)}));
  }, [updateServer, id]);

  // Once both engines have looked: installs there the CLIs signed in here that were never set up there, and keeps
  // which are, in this computer's record of the server. How many times it started installs, so the window shows them.
  const [setup, setSetup] = useState(0);
  const asked = useRef(new Set<ProviderId>());
  const theirs = api.snapshot?.looked ? api.snapshot.providers : undefined;
  const {install} = api.actions;
  useEffect(() => {
    if (!mine || !theirs) return;
    const plan = serverSetup(mine, theirs, clis);
    const missing = plan.install.filter(provider => !asked.current.has(provider));
    for (const provider of missing) {
      asked.current.add(provider);
      install(provider);
    }
    if (missing.length) setSetup(count => count + 1);
    if (plan.done.length !== (clis?.length ?? 0)) updateEnvironment(id, {clis: plan.done}).catch(() => undefined);
  }, [mine, theirs, clis, install, updateEnvironment, id]);
  const server = useMemo(() => ({setup, update: {...update, version, localVersion, onUpdate}}), [setup, update, version, localVersion, onUpdate]);
  useEffect(() => { onReport(id, {api, state, resume: again, server}); }, [onReport, id, api, state, again, server]);
  return null;
});
