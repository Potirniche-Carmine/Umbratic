import {dot, type Dot} from './attention';
import type {Channel, Provider, Seat} from './protocol';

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

/** The chat a model's row opens: the newest of its DMs, or none yet. */
export function latestDm(channels: Channel[], seat: Pick<Seat, 'provider' | 'model'>): Channel | null {
  let latest: Channel | null = null;
  for (const channel of channels) if (chatsWith(channel, seat) && (!latest || lastAt(channel) > lastAt(latest))) latest = channel;
  return latest;
}

/** The dot of a model's row: the most pressing of its chats', yellow before blue before grey. */
export function modelDot(channels: Channel[], seat: Pick<Seat, 'provider' | 'model'>): Dot | null {
  const rank: Record<Dot, number> = {waiting: 3, unread: 2, working: 1};
  let best: Dot | null = null;
  for (const channel of channels) {
    if (!chatsWith(channel, seat)) continue;
    const state = dot(channel);
    if (state && (!best || rank[state] > rank[best])) best = state;
  }
  return best;
}

/** A folder by the last part of its path. */
export function folderName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export type ChatGroup = {folder: string | null; name: string; chats: Channel[]};

/** Past chats with a model, by folder: each folder's newest first, the folder with the newest chat first. */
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
