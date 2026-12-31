import {useEffect, useMemo, useState, useSyncExternalStore} from 'react';
import {DEFAULT_SETTINGS} from './defaultSettings';
import {Engine, type EngineLink} from './engine';
import {engineActions} from './engineActions';
import {EngineState, type NoticeSource} from './engineState';
import type {Environment, Methods, ProviderId, ServerQuestion, Settings, Theme} from './protocol';

/** Where the engine listens, the launch key, and the saved theme as the host read them from the engine's first line. */
export type EngineProps = {url: string; key: string; theme?: Theme};
/** A link made elsewhere: the phone's, through the relay. It may call only what the engine lists for a phone, and
 * whoever made it closes it. */
export type RemoteProps = {link: EngineLink};

/** What an engine says, kept current, and what the person can do with it. `active`: it is the one on screen. */
export function useEngine(props: EngineProps | RemoteProps, active = true, noticeSource?: NoticeSource) {
  const link = 'link' in props ? props.link : null;
  const {url, key} = 'url' in props ? props : {url: '', key: ''};
  // One warmed behind the screen stays on its Board until it is opened, so that nothing in it is marked read.
  const [shownFirst] = useState(active);
  const state = useMemo(() => new EngineState(link ?? new Engine(url, key), link !== null, link !== null && !shownFirst), [link, url, key, shownFirst]);
  state.active = active;
  state.noticeSource = noticeSource ?? {};
  const view = useSyncExternalStore(state.subscribe, () => state.view);
  const {openId, status, snapshot} = view;

  useEffect(() => state.start(), [state]);
  useEffect(() => (active ? state.showPictures() : undefined), [state, active]);
  useEffect(() => { if (link && status === 'open') state.watchStream(); }, [state, link, active, openId, status]);

  const actions = useMemo(() => engineActions(state), [state]);
  const settings = useMemo<Settings>(() => ({
    ...DEFAULT_SETTINGS,
    ...snapshot?.settings,
    browser: {...DEFAULT_SETTINGS.browser, ...snapshot?.settings.browser},
    computer: {...DEFAULT_SETTINGS.computer, ...snapshot?.settings.computer},
  }), [snapshot?.settings]);
  // The same object until something in it changes: a warmed environment hands it up to the window.
  return useMemo(() => ({...view, channel: snapshot?.channels.find(item => item.id === openId) ?? null, settings, actions}), [view, snapshot, openId, settings, actions]);
}

export type EngineApi = ReturnType<typeof useEngine>;
export type Actions = EngineApi['actions'];

/**
 * The other computers this one keeps pairings for (Environments in the sidebar), over a connection of its own to this
 * computer's engine: it stays while the window shows another computer. Every answer is the whole list.
 */
export function useEnvironments(props: EngineProps | undefined) {
  const url = props?.url, key = props?.key;
  const engine = useMemo(() => (url && key ? new Engine(url, key, {events: ['environments', 'serverprompt']}) : null), [url, key]);
  const [environments, setEnvironments] = useState<Environment[]>([]);
  /** What `ssh` asks while it reaches a server, first asked first. */
  const [questions, setQuestions] = useState<ServerQuestion[]>([]);
  useEffect(() => {
    if (!engine) return;
    const refresh = () => { engine.call('environments.list', {}).then(setEnvironments, () => undefined); };
    const offs = [
      engine.onStatus(next => { if (next === 'open') refresh(); }),
      engine.onBehind(refresh),
      engine.on('environments', setEnvironments),
      engine.on('serverprompt', asked => setQuestions(now => ('closed' in asked
        ? now.filter(item => item.id !== asked.id)
        : [...now.filter(item => item.id !== asked.id), asked]))),
    ];
    if (engine.status === 'open') refresh();
    return () => { offs.forEach(off => off()); engine.close(); };
  }, [engine]);
  const actions = useMemo(() => {
    const call = <M extends 'environments.add' | 'environments.update' | 'environments.remove'>(method: M, params: Methods[M]['params']) =>
      (engine ? engine.call(method, params) : Promise.reject(new Error('The engine is not reachable.'))).then(list => { setEnvironments(list); return list; });
    return {
      /** Keeps a pairing with another computer; one with the same id is replaced. */
      addEnvironment: (name: string, pairing: unknown) => call('environments.add', {name, pairing}),
      /** Keeps a server reached over SSH as `user@host`, signing in with the private key file given, if one is. */
      addServer: (name: string, ssh: string, identity: string) => call('environments.add', {name, ssh, ...(identity ? {identity} : {})}),
      /** Answers a question `ssh` asked: what was typed, `yes` to trust a server, or null for Cancel; `remember` keeps a
       * password or passphrase in this computer's store of passwords. */
      answerQuestion: (id: string, answer: string | null, remember = false) => {
        setQuestions(now => now.filter(item => item.id !== id));
        engine?.call('environments.answer', {id, answer, remember}).catch(() => undefined);
      },
      /** Lists a folder of this computer, for choosing a private key: this computer's whichever environment is open. */
      browse: (path?: string, files?: boolean) => (engine ? engine.call('browse', {path, files}) : Promise.reject(new Error('The engine is not reachable.'))),
      /** Sets up a server over SSH and opens the tunnel to it: its engine's address and key. */
      connectServer: (id: string) => (engine ? engine.call('environments.connect', {id}) : Promise.reject(new Error('The engine is not reachable.'))),
      /** Re-runs setup for a server over SSH at this computer's version and opens a fresh tunnel to it. */
      updateServer: (id: string) => (engine ? engine.call('environments.serverUpdate', {id}) : Promise.reject(new Error('The engine is not reachable.'))),
      /** Closes the tunnel to a server over SSH. */
      disconnectServer: (id: string) => { engine?.call('environments.disconnect', {id}).catch(() => undefined); },
      /** Renames an environment, keeps what its link changed of its pairing, or the CLIs set up on a server. */
      updateEnvironment: (id: string, change: {name?: string; pairing?: unknown; clis?: ProviderId[]}) => call('environments.update', {id, ...change}),
      /** Forgets an environment and its pairing. */
      removeEnvironment: (id: string) => call('environments.remove', {id}),
      /** Resolves a Tailscale IPv4 or MagicDNS hostname to its `100.64.0.0/10` IPv4 (null if not found). */
      resolveEnvironmentHost: (host: string) => (engine ? engine.call('environments.resolve', {host}).then(result => result.ip, () => null) : Promise.resolve<string | null>(null)),
    };
  }, [engine]);
  return {environments, questions, ...actions};
}

export type EnvironmentsApi = ReturnType<typeof useEnvironments>;
