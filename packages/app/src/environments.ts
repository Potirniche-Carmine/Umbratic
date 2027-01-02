/**
 * Other computers this one reaches as a phone does, through remote control (`docs/remote.md`): what the sidebar calls
 * them, what a link to one may ask for, and what the window says of it while it is not up.
 */
import type {EngineStatus} from './engine';
import type {Methods, Provider, ProviderId, Settings} from './protocol';
import type {RemoteState, StoredPairing} from './remote/client';
import {relayHost} from './remote/pairing';
import {clockTime} from './tasks';

/** This computer's row in Environments. */
export function thisComputer(platform: {macos: boolean; windows: boolean}): string {
  return platform.macos ? 'This Mac' : platform.windows ? 'This PC' : 'This computer';
}

/** The name this computer gives itself to the other one, which lists it with the phones it pairs with. */
export function deviceName(userName: string, platform: {macos: boolean; windows: boolean}): string {
  const kind = platform.macos ? 'Mac' : platform.windows ? 'PC' : 'Computer';
  const name = userName.trim();
  return name ? `${name}’s ${kind}`.slice(0, 60) : kind;
}

/** What an environment is called until its computer says its own name: where it is reached. */
export function defaultName(pairing: Pick<StoredPairing, 'relay'>): string {
  return relayHost(pairing.relay);
}

/** The computer's own name for an environment still called by its default one, or null to leave its name be. */
export function namedAfter(environment: {name: string; pairing: unknown}, computer: string | null | undefined): string | null {
  const said = computer?.trim();
  const relay = ((environment.pairing ?? {}) as {relay?: unknown}).relay;
  if (!said || typeof relay !== 'string' || environment.name !== defaultName({relay}) || said === environment.name) return null;
  return said;
}

/** Presence dot shown beside a paired environment in the sidebar (green = online, red = offline, pulse = connecting). */
export type EnvironmentPresence = 'online' | 'offline' | 'connecting';

/** Maps a warm remote link's live state to the sidebar status dot (undefined for one not connected). */
export function environmentPresence(state: RemoteState | undefined): EnvironmentPresence | undefined {
  if (!state) return undefined;
  if (state.kind === 'ready') return 'online';
  if (state.kind === 'connecting') return state.unreachable ? 'offline' : 'connecting';
  return 'offline';
}

/** What another computer lets this one do, as it lets a phone (`crates/umbratic-engine/src/remote/role.rs`). */
export const REMOTE_METHODS: readonly (keyof Methods)[] = [
  'snapshot', 'board', 'automations.list', 'automations.set', 'automations.remove', 'automations.run', 'skills.list', 'skills.get',
  'projects.create', 'projects.update', 'projects.remove',
  'channels.open', 'channels.earlier', 'channels.read', 'channels.create',
  'channels.rename', 'channels.remove', 'channels.autoContinue', 'channels.continue', 'channels.git', 'team.set', 'providers.limits',
  'steps', 'steps.watch', 'streams.watch', 'dms.create', 'dms.setModel', 'dms.setEffort', 'dms.archive', 'dms.unarchive',
  'send', 'send.now', 'send.cancel', 'stop', 'channels.allow', 'images.read', 'tasks.diff',
  'artifacts.list', 'artifacts.read', 'artifacts.preview', 'files.page', 'files.part',
  'dictation.transcribe', 'dictation.feed', 'settings.set',
];

/** Methods that stay local to the host computer even when a paired desktop Environment has full remote control. */
export const LOCAL_ONLY_METHODS: readonly (keyof Methods)[] = [
  'remote.get', 'remote.set', 'remote.tailscale', 'remote.relay', 'remote.forget', 'remote.pair', 'remote.revoke',
  'environments.list', 'environments.add', 'environments.update', 'environments.remove', 'environments.resolve',
  'environments.connect', 'environments.serverUpdate', 'environments.disconnect', 'environments.answer',
  'dictation.start', 'dictation.stop', 'dictation.devices', 'feedback.send',
];

/** Whether the engine the window talks to does `method`: this computer's does all; a remote desktop Environment with
 * full control does everything except local-host pairing/mic controls; an older 0.3.3 host falls back to the phone list. */
export function canCall(remote: boolean, method: keyof Methods, fullControl = false): boolean {
  if (!remote) return true;
  if (fullControl) return !LOCAL_ONLY_METHODS.includes(method);
  return REMOTE_METHODS.includes(method);
}

/** How this window is laid out and behaves: this computer's, kept as they are while another computer is open. */
export const VIEW_SETTINGS: readonly (keyof Settings)[] = [
  'theme', 'sendWithEnter', 'queueMessages', 'suggestReplies', 'shortcuts', 'sidebarWidth', 'panelWidth', 'composerWidth', 'boardWorkers', 'boardHours', 'autoArchiveHours',
  'checkUpdates', 'keepAwake', 'dictationEngine', 'dictationDevice', 'notifications',
];

/** Another computer's settings as this window uses them: its own, but this window's layout and behaviour. */
export function viewSettings(remote: Settings, here: Partial<Settings>): Settings {
  const merged = {...remote};
  for (const key of VIEW_SETTINGS) {
    if (here[key] !== undefined) (merged as Record<string, unknown>)[key] = here[key];
  }
  return merged;
}

/** Quiet status label shown while switching to a remote environment before its first snapshot arrives. */
export function environmentLoadingLabel(name: string, state: RemoteState | undefined, status: EngineStatus): string {
  const computer = name.trim() || 'computer';
  return state?.kind === 'ready' || status === 'open' ? `Loading ${computer}…` : `Connecting to ${computer}…`;
}

/** How long to wait while disconnected before offering a manual Try again action. */
export const RECONNECT_RETRY_MS = 30_000;

/** What the desktop window shows for another computer given its link state, snapshot presence, and retry timer. */
export type DesktopConnectionView =
  | {kind: 'ready'; dimmed: boolean; notice: string | null; retry: boolean; retryLabel: string | null; composerReason: string | null}
  | {kind: 'connecting'; label: string}
  | {kind: 'error'; message: string; retryLabel: string | null; canRemove: boolean};

/**
 * Decides what the desktop window shows for another computer from its link state, whether a snapshot has arrived yet,
 * and whether a disconnect has lasted long enough to offer Try again.
 */
export function desktopConnectionView(
  state: RemoteState | undefined,
  computer: string,
  hasSnapshot: boolean,
  options: {server?: boolean; retryElapsed?: boolean} = {},
): DesktopConnectionView {
  const effective: RemoteState = state ?? {kind: 'connecting'};
  if (!hasSnapshot) {
    if (effective.kind === 'unpaired' || effective.kind === 'failed') {
      return {
        kind: 'error',
        message: remoteWords(effective, computer) ?? 'Could not connect',
        retryLabel: options.server && effective.kind === 'failed' ? 'Try again' : null,
        canRemove: true,
      };
    }
    if (effective.kind === 'paused' || effective.kind === 'replaced') {
      return {
        kind: 'error',
        message: remoteWords(effective, computer) ?? 'Paused',
        retryLabel: 'Go on',
        canRemove: false,
      };
    }
    if (effective.kind === 'offline' || effective.kind === 'limited' || (effective.kind === 'connecting' && effective.unreachable)) {
      return {
        kind: 'error',
        message: remoteWords(effective, computer) ?? `Can't reach ${computer}`,
        retryLabel: options.retryElapsed ? 'Try again' : null,
        canRemove: false,
      };
    }
    return {
      kind: 'connecting',
      label: computer.trim() ? `Connecting to ${computer.trim()}…` : 'Connecting…',
    };
  }

  if (effective.kind === 'ready') {
    return {kind: 'ready', dimmed: false, notice: null, retry: false, retryLabel: null, composerReason: null};
  }
  const reconnecting = effective.kind === 'connecting' && !effective.unreachable;
  const notice = reconnecting ? 'Reconnecting…' : remoteWords(effective, computer);
  const held = effective.kind === 'paused' || effective.kind === 'replaced';
  const serverFailed = !!options.server && effective.kind === 'failed';
  const retry = held || serverFailed || (!!options.retryElapsed && (effective.kind === 'connecting' || effective.kind === 'offline'));
  const retryLabel = held ? 'Go on' : retry ? 'Try again' : null;
  return {kind: 'ready', dimmed: true, notice, retry, retryLabel, composerReason: notice};
}

/** What the window says of the link to another computer, or null while it is up. */
export function remoteWords(state: RemoteState, computer: string): string | null {
  switch (state.kind) {
    case 'ready': return null;
    case 'connecting': return state.unreachable ? `Can't reach ${computer}` : 'Connecting…';
    case 'offline': return `${computer} is offline`;
    case 'paused': return 'Paused · Click to go on';
    case 'replaced': return 'Opened elsewhere · Click to go on';
    case 'limited': return state.until ? `The relay's daily limit is reached · Until ${clockTime(state.until)}` : "The relay's daily limit is reached";
    case 'unpaired': return 'No longer paired';
    case 'failed': return state.message?.length ? state.message : 'Could not pair';
  }
}

/** Whether a server that could not be reached may answer a later try as it is: nothing answered, or the network was
 * away, and it did not refuse this computer. The words are the engine's (`remote/ssh.rs`) and OpenSSH's. */
export function serverMayAnswer(why: string): boolean {
  if (why.endsWith('It updates once they finish.')) return true;
  return /^Could not connect to .+ over SSH: /.test(why) && !/permission denied|host key|authentication|identity file|bad configuration/i.test(why);
}

/** The SSH address with the port, when one is given apart: `user@host:port`. */
export function sshAddress(server: string, port: string): string {
  const host = server.trim();
  return port.trim() ? `${host}:${port.trim()}` : host;
}

/** Whether a server's reported version differs from this computer's (ignoring a leading `v` and whitespace). */
export function serverVersionDiffers(server: string | undefined, local: string | undefined): boolean {
  const clean = (version: string | undefined) => (version ?? '').trim().replace(/^v/, '');
  const a = clean(server);
  const b = clean(local);
  return a.length > 0 && b.length > 0 && a !== b;
}

/** Whether the computer behind `snapshot` runs Linux: local Linux app, SSH server, or paired Linux machine. */
export function isLinuxEngine(
  snapshot: {home: string; data: string} | null | undefined,
  options: {localLinux: boolean; away: boolean; ssh?: boolean},
): boolean {
  if (!options.away) return options.localLinux;
  if (options.ssh) return true;
  if (!snapshot) return false;
  const home = snapshot.home.trim();
  const data = snapshot.data.trim();
  if (!home && !data) return false;
  if (/[\\:]/.test(home) || /[\\:]/.test(data)) return false;
  if (home.startsWith('/Users/') || data.includes('/Library/Application Support/')) return false;
  return home.startsWith('/') || data.startsWith('/');
}

/**
 * What opening a server does for its CLIs: each one signed in on this computer that is not yet in `done` (set up there
 * before) is installed there when it is not, and becomes done, so one the person later removes there stays removed.
 * One busy there (being installed or signed in already) waits; one the server does not know is done.
 */
export function serverSetup(here: readonly Provider[], there: readonly Provider[], done: readonly ProviderId[] = []): {install: ProviderId[]; done: ProviderId[]} {
  const install: ProviderId[] = [];
  const now = [...done];
  for (const mine of here) {
    if (!mine.installed || !mine.signedIn || now.includes(mine.id)) continue;
    const theirs = there.find(item => item.id === mine.id);
    if (theirs?.busy) continue;
    if (theirs && !theirs.installed) install.push(mine.id);
    now.push(mine.id);
  }
  return {install, done: now};
}
