import {dot, type Dot} from './attention';
import type {Automation, Channel, Provider} from './protocol';
import {agentModelName} from './team';

/** When a chat was last at: its last reply, else when it began. */
export const lastAt = (channel: Channel) => channel.repliedAt ?? channel.createdAt;

/** A folder by the last part of its path. */
export function folderName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** The chat an automation opens when clicked on the Board: the direct chat it last ran in when that chat still exists
 * and is not archived, or otherwise the automation's own team chat. */
export function automationTargetChannel(automation: Pick<Automation, 'channelId' | 'lastChannelId'>, channels: Channel[]): string {
  if (automation.lastChannelId) {
    const last = channels.find(channel => channel.id === automation.lastChannelId);
    if (last && !last.archived) return last.id;
  }
  return automation.channelId;
}

/** A project's chats grouped for its sidebar: team chats, direct chats, and archived chats, each newest first. */
export function projectChats(channels: Channel[], projectId: string): {chats: Channel[]; direct: Channel[]; archived: Channel[]} {
  const chats: Channel[] = [];
  const direct: Channel[] = [];
  const archived: Channel[] = [];
  for (const channel of channels) {
    if (channel.projectId !== projectId) continue;
    if (channel.archived) archived.push(channel);
    else if (channel.kind === 'dm') direct.push(channel);
    else chats.push(channel);
  }
  const newest = (a: Channel, b: Channel) => lastAt(b) - lastAt(a);
  return {chats: chats.sort(newest), direct: direct.sort(newest), archived: archived.sort(newest)};
}

/** The chats that archiving all of a project's takes: not one that is working, waits for the person or has an automation. */
export function archivable(channels: Channel[], automations: Pick<Automation, 'channelId'>[], projectId: string): string[] {
  const kept = new Set(automations.map(item => item.channelId));
  return channels
    .filter(item => item.projectId === projectId && !item.archived && !item.working && dot(item) !== 'waiting' && !kept.has(item.id))
    .map(item => item.id);
}

/** The most pressing dot of a project's chats that are not archived: waiting, then unread, then working. */
export function projectDot(channels: Channel[], projectId: string): Dot | null {
  let unread = false;
  let working = false;
  for (const channel of channels) {
    if (channel.projectId !== projectId || channel.archived) continue;
    const state = dot(channel);
    if (state === 'waiting') return 'waiting';
    if (state === 'unread') unread = true;
    else if (state === 'working') working = true;
  }
  return unread ? 'unread' : working ? 'working' : null;
}

/** The chat a project's icon opens: its last open chat while it still belongs to the project and is not archived, else
 * its newest non-archived chat that no automation made, else its newest non-archived chat, else null. */
export function projectChat(channels: Channel[], projectId: string, lastChats?: Record<string, string>): Channel | null {
  const id = lastChats?.[projectId];
  if (id) {
    const last = channels.find(channel => channel.id === id);
    if (last && last.projectId === projectId && !last.archived) return last;
  }
  let latest: Channel | null = null;
  let anyLatest: Channel | null = null;
  for (const channel of channels) {
    if (channel.projectId !== projectId || channel.archived) continue;
    if (!anyLatest || lastAt(channel) > lastAt(anyLatest)) anyLatest = channel;
    if (!channel.automation && (!latest || lastAt(channel) > lastAt(latest))) latest = channel;
  }
  return latest ?? anyLatest;
}

const EMPTY_SET: ReadonlySet<string> = new Set();

/** Where to go when the open chat is deleted or archived along with `gone`: the newest other chat of its project, of
 * its kind first, that is not archived or in `gone`; else null. */
export function chatAfter(channels: Channel[], open: Channel, gone: ReadonlySet<string>): Channel | null {
  let sameKind: Channel | null = null;
  let otherKind: Channel | null = null;
  for (const channel of channels) {
    if (channel.projectId !== open.projectId || channel.id === open.id || channel.archived || gone.has(channel.id)) continue;
    if (channel.kind === open.kind) {
      if (!sameKind || lastAt(channel) > lastAt(sameKind)) sameKind = channel;
    } else if (!otherKind || lastAt(channel) > lastAt(otherKind)) {
      otherKind = channel;
    }
  }
  return sameKind ?? otherKind;
}

/** The chat to show when the one on screen is gone (or on first load): another non-archived chat of `wasOpen`'s
 * project first, else the engine's non-archived `current`, else the first non-archived team or direct chat, else null. */
export function fallbackChat(channels: Channel[], current: string | null, wasOpen?: Channel | null): string | null {
  if (wasOpen) {
    const sameProject = chatAfter(channels, wasOpen, EMPTY_SET);
    if (sameProject) return sameProject.id;
  }
  if (current && channels.some(item => item.id === current && !item.archived)) return current;
  return (channels.find(item => !item.archived && item.kind === 'channel')
    ?? channels.find(item => !item.archived))?.id ?? null;
}

/** A direct chat's model name for lists, or '' for a team chat. */
export function chatModelName(channel: Channel, providers: Provider[]): string {
  if (channel.kind !== 'dm' || !channel.model) return '';
  const name = providers.find(item => item.id === channel.model!.provider)?.agent ?? channel.model.provider;
  return agentModelName({provider: channel.model.provider, model: channel.model.model, name}, providers);
}
