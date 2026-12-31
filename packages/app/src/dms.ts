import {dot, type Dot} from './attention';
import {lastAt} from './projects';
import type {Channel, Provider, Seat} from './protocol';

/** The models the sidebar lists under Direct Messages: those kept in Settings, or else each signed-in CLI's default. */
export function dmModels(kept: Seat[] | undefined, providers: Provider[]): Seat[] {
  if (kept?.length) return kept;
  return providers
    .filter(provider => provider.signedIn && provider.models.length)
    .map(provider => {
      const chosen = provider.models.find(model => model.default) ?? provider.models[0];
      return {provider: provider.id, model: chosen.id, effort: 'default', fast: false};
    });
}

/** A DM chat is with this model (optionally scoped to `projectId`): the same CLI and the same model, whatever its effort. */
export function chatsWith(channel: Channel, seat: Pick<Seat, 'provider' | 'model'>, projectId?: string): boolean {
  return channel.kind === 'dm'
    && (!projectId || channel.projectId === projectId)
    && !!channel.model
    && channel.model.provider === seat.provider
    && channel.model.model === seat.model;
}

/** The `lastChats` key for a model inside a project. */
export function dmLastChatKey(projectId: string, seat: Pick<Seat, 'provider' | 'model'>): string {
  return `${projectId}/${seat.provider}/${seat.model}`;
}

/** The newest of a model's DMs in `projectId` that is not archived and that no automation made, or none. */
export function latestDm(channels: Channel[], seat: Pick<Seat, 'provider' | 'model'>, projectId: string): Channel | null {
  let latest: Channel | null = null;
  for (const channel of channels) {
    if (chatsWith(channel, seat, projectId) && !channel.archived && !channel.automation
      && (!latest || lastAt(channel) > lastAt(latest))) {
      latest = channel;
    }
  }
  return latest;
}

/** The chat a model's row opens in `projectId`: the one last open with it, an automation's too, or the latest of
 * the person's own when that one is gone, archived, or now with another model. */
export function modelChat(
  channels: Channel[],
  seat: Pick<Seat, 'provider' | 'model'>,
  projectId: string,
  lastChats: Record<string, string> | undefined,
): Channel | null {
  const id = lastChats?.[dmLastChatKey(projectId, seat)];
  const last = id ? channels.find(channel => channel.id === id) : undefined;
  return last && chatsWith(last, seat, projectId) && !last.archived
    ? last
    : latestDm(channels, seat, projectId);
}

/** The most pressing dot of every DM model (`provider/model`) in `projectId` in one pass over the chats. */
export function modelDots(channels: Channel[], projectId: string): Map<string, Dot> {
  const best = new Map<string, {state: Dot; at: number}>();
  for (let i = 0; i < channels.length; i++) {
    const channel = channels[i];
    if (channel.projectId !== projectId || channel.kind !== 'dm' || !channel.model || channel.archived) continue;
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

/** A model's past chats in `projectId`: active newest first, then archived newest first. */
export function pastModelChats(
  channels: Channel[],
  seat: Pick<Seat, 'provider' | 'model'>,
  projectId: string,
): {active: Channel[]; archived: Channel[]} {
  const active: Channel[] = [];
  const archived: Channel[] = [];
  for (const channel of channels) {
    if (!chatsWith(channel, seat, projectId)) continue;
    if (channel.archived) archived.push(channel);
    else active.push(channel);
  }
  const newest = (a: Channel, b: Channel) => lastAt(b) - lastAt(a);
  return {active: active.sort(newest), archived: archived.sort(newest)};
}

/** Where to go when a DM chat is deleted or archived along with `gone`: the newest remaining chat with the same model
 * in the same project that is not archived or in `gone`, else null (caller starts a fresh chat with the same model). */
export function nextModelChat(channels: Channel[], open: Channel, gone: ReadonlySet<string>): Channel | null {
  if (open.kind !== 'dm' || !open.model) return null;
  let best: Channel | null = null;
  for (const channel of channels) {
    if (channel.id === open.id || channel.archived || gone.has(channel.id)) continue;
    if (!chatsWith(channel, open.model, open.projectId)) continue;
    if (!best || lastAt(channel) > lastAt(best)) best = channel;
  }
  return best;
}
