/**
 * Other computers this one reaches as a phone does, through remote control (`docs/remote.md`): what the sidebar calls
 * them, what a link to one may ask for, and what the window says of it while it is not up.
 */
import type {Methods, Settings} from './protocol';
import type {RemoteState, StoredPairing} from './remote/client';
import {isTailscaleOrigin, relayHost} from './remote/pairing';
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
  const relay = (environment.pairing as {relay?: unknown} | null)?.relay;
  if (!said || typeof relay !== 'string' || environment.name !== defaultName({relay}) || said === environment.name) return null;
  return said;
}

/** Presence dot shown beside a paired environment in the sidebar (green = online, red = offline, pulse = connecting). */
export type EnvironmentPresence = 'online' | 'offline' | 'connecting';

/** Whether an environment pairs directly over Tailscale (zero relay quota, safe to keep warm in the background). */
export function isTailscaleEnvironment(environment: {pairing: unknown}): boolean {
  const relay = (environment.pairing as {relay?: unknown} | null)?.relay;
  return typeof relay === 'string' && isTailscaleOrigin(relay);
}

/** Maps a warm remote link's live state to the sidebar status dot (undefined for an unopened relay environment). */
export function environmentPresence(state: RemoteState | undefined): EnvironmentPresence | undefined {
  if (!state) return undefined;
  if (state.kind === 'ready') return 'online';
  if (state.kind === 'connecting') return state.unreachable ? 'offline' : 'connecting';
  return 'offline';
}

/** What another computer lets this one do, as it lets a phone (`crates/umbratic-engine/src/remote/role.rs`). */
export const REMOTE_METHODS: readonly (keyof Methods)[] = [
  'snapshot', 'board', 'automations.list', 'channels.open', 'channels.earlier', 'channels.read', 'steps', 'steps.watch',
  'dms.open', 'dms.newSession', 'dms.past', 'send', 'send.now', 'send.cancel', 'stop', 'channels.allow', 'images.read',
  'tasks.diff', 'dictation.transcribe',
];

/** Methods that stay local to the host computer even when a paired desktop Environment has full remote control. */
export const LOCAL_ONLY_METHODS: readonly (keyof Methods)[] = [
  'remote.get', 'remote.set', 'remote.tailscale', 'remote.relay', 'remote.forget', 'remote.pair', 'remote.revoke',
  'environments.list', 'environments.add', 'environments.update', 'environments.remove', 'environments.resolve',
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
  'theme', 'sendWithEnter', 'queueMessages', 'shortcuts', 'sidebarWidth', 'panelWidth', 'composerWidth', 'boardWorkers', 'boardHours',
  'checkUpdates', 'keepAwake', 'dictationEngine', 'dictationDevice',
];

/** Another computer's settings as this window uses them: its own, but this window's layout and behaviour. */
export function viewSettings(remote: Settings, here: Partial<Settings>): Settings {
  const merged = {...remote};
  for (const key of VIEW_SETTINGS) {
    if (here[key] !== undefined) (merged as Record<string, unknown>)[key] = here[key];
  }
  return merged;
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
    case 'failed': return state.message || 'Could not pair';
  }
}
