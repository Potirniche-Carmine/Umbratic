import {dot, type Dot} from './attention';
import type {Automation, Channel, Provider, Seat} from './protocol';

/** The models the sidebar lists under Direct Messages: those kept in Settings, or else each signed-in CLI's default. */
export function dmModels(kept: Seat[], providers: Provider[]): Seat[] {
  if (kept.length) return kept;
  return providers.filter(provider => provider.signedIn && provider.models.length)
    .map(provider => ({provider: provider.id, model: provider.models[0].id, effort: 'default', fast: false}));
}

/** A DM chat is with this model: the same CLI and the same model, whatever its effort. */
export function chatsWith(channel: Channel, seat: Pick<Seat, 'provider' | 'model'>): boolean {
  return channel.kind === 'dm' && !!channel.model && channel.model.provider === seat.provider && channel.model.model === seat.model;
}

/** When a chat was last at: its last reply, else when it began. */
export const lastAt = (channel: Channel) => channel.repliedAt ?? channel.createdAt;

/** The newest of a model's DMs that is not archived and that no automation made, or none. */
export function latestDm(channels: Channel[], seat: Pick<Seat, 'provider' | 'model'>): Channel | null {
  let latest: Channel | null = null;
  for (const channel of channels) {
    if (chatsWith(channel, seat) && !channel.archived && !channel.automation && (!latest || lastAt(channel) > lastAt(latest))) latest = channel;
  }
  return latest;
}

/** The chat a model's row opens: the one last open with it, or the latest when that one is gone, archived, an
 * automation's or now with another model. */
export function modelChat(channels: Channel[], seat: Pick<Seat, 'provider' | 'model'>, lastChats: Record<string, string> | undefined): Channel | null {
  const id = lastChats?.[`${seat.provider}/${seat.model}`];
  const last = id ? channels.find(channel => channel.id === id) : undefined;
  return last && chatsWith(last, seat) && !last.archived && !last.automation ? last : latestDm(channels, seat);
}

/** The channel an automation opens when clicked on the Board: the DM it last ran in when that chat still exists
 * and is not archived, or otherwise the automation's own team channel. */
export function automationTargetChannel(automation: Pick<Automation, 'channelId' | 'lastChannelId'>, channels: Channel[]): string {
  if (automation.lastChannelId) {
    const last = channels.find(channel => channel.id === automation.lastChannelId);
    if (last && !last.archived) return last.id;
  }
  return automation.channelId;
}

/** The dot of a model's row: that of its most recent chat with one that is not archived, by when each was last at. */
export function modelDot(channels: Channel[], seat: Pick<Seat, 'provider' | 'model'>): Dot | null {
  let best: Dot | null = null;
  let bestAt = -Infinity;
  for (let i = 0; i < channels.length; i++) {
    const channel = channels[i];
    if (!chatsWith(channel, seat) || channel.archived) continue;
    const state = dot(channel);
    if (state && lastAt(channel) > bestAt) {
      best = state;
      bestAt = lastAt(channel);
    }
  }
  return best;
}

/** `modelDot` for every DM model (`provider/model`) in one pass over the chats. */
export function modelDots(channels: Channel[]): Map<string, Dot> {
  const best = new Map<string, {state: Dot; at: number}>();
  for (let i = 0; i < channels.length; i++) {
    const channel = channels[i];
    if (channel.kind !== 'dm' || !channel.model || channel.archived) continue;
    const state = dot(channel);
    if (!state) continue;
    const key = `${channel.model.provider}/${channel.model.model}`;
    const at = lastAt(channel);
    const prev = best.get(key);
    if (!prev || at > prev.at) best.set(key, {state, at});
  }
  const dots = new Map<string, Dot>();
  for (const [key, {state}] of best) dots.set(key, state);
  return dots;
}

/** A folder by the last part of its path. */
export function folderName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export type ChatGroup = {folder: string | null; name: string; chats: Channel[]};

/** Past chats with a model, by folder: each folder's newest first, the folder with the newest chat first. Give it
 * those that are not archived. */
export function chatGroups(chats: Channel[]): ChatGroup[] {
  const byFolder = new Map<string | null, Channel[]>();
  for (const chat of chats) {
    const list = byFolder.get(chat.folder);
    if (list) list.push(chat); else byFolder.set(chat.folder, [chat]);
  }
  const groups = [...byFolder].map(([folder, list]) => ({
    folder, name: folder ? folderName(folder) : 'No folder', chats: list.sort((a, b) => lastAt(b) - lastAt(a)),
  }));
  return groups.sort((a, b) => lastAt(b.chats[0]) - lastAt(a.chats[0]));
}

/** A model's chats as its panel lists them: those in use by folder, and the archived ones, newest first. */
export function pastChats(chats: Channel[]): {groups: ChatGroup[]; archived: Channel[]} {
  const live: Channel[] = [];
  const archived: Channel[] = [];
  for (const chat of chats) (chat.archived ? archived : live).push(chat);
  return {groups: chatGroups(live), archived: archived.sort((a, b) => lastAt(b) - lastAt(a))};
}

/** The chat to go to when the open one is deleted along with `gone`: the newest other chat with its model that is
 * not archived, or null for a new one. */
export function nextChat(chats: Channel[], open: Channel, gone: ReadonlySet<string>): Channel | null {
  if (!open.model) return null;
  return latestDm(chats.filter(chat => chat.id !== open.id && !gone.has(chat.id)), open.model);
}

/** The models the phone lists under Direct Messages: the sidebar's, then each other model a chat is with, the one
 * last at first, so that no chat is out of reach. */
export function phoneDmModels(kept: Seat[], providers: Provider[], channels: Channel[]): Seat[] {
  const listed = dmModels(kept, providers);
  const others = new Map<string, {seat: Seat; at: number}>();
  for (const channel of channels) {
    if (channel.kind !== 'dm' || !channel.model || listed.some(seat => chatsWith(channel, seat))) continue;
    const key = `${channel.model.provider}/${channel.model.model}`;
    const prev = others.get(key);
    if (!prev || lastAt(channel) > prev.at) {
      others.set(key, {seat: {provider: channel.model.provider, model: channel.model.model, effort: 'default', fast: false}, at: lastAt(channel)});
    }
  }
  return [...listed, ...[...others.values()].sort((a, b) => b.at - a.at).map(item => item.seat)];
}

/** Every chat with a model, archived ones too. */
export function chatsOf(channels: Channel[], seat: Pick<Seat, 'provider' | 'model'>): Channel[] {
  return channels.filter(channel => chatsWith(channel, seat));
}
