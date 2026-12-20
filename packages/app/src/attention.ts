import type {Channel, KeepAwake} from './protocol';

/**
 * The one dot a channel or DM shows, the most pressing first: yellow while it waits on the person (the lead asked a
 * question, or the run stopped with an error), blue while a reply to them is unread, grey while its agents work.
 */
export type Dot = 'waiting' | 'unread' | 'working';

export function dot(channel: Channel): Dot | null {
  if (channel.waiting) return 'waiting';
  if (channel.unread > 0) return 'unread';
  return (channel.working || channel.tasksPaused) ? 'working' : null;
}

/** The dot of the Board for every channel and DM that is not archived: yellow before blue. Agents at work show none. */
export function summary(channels: Channel[]): 'waiting' | 'unread' | null {
  if (channels.some(channel => channel.waiting && !channel.archived)) return 'waiting';
  return channels.some(channel => channel.unread > 0 && !channel.archived) ? 'unread' : null;
}

/** Yellow or blue: what waits to be looked at. */
export function outstanding(channel: Channel): boolean {
  return !!channel.waiting || channel.unread > 0;
}

/** Blue, which reading clears. A question stays until it is answered, and a stop until the person writes again. */
export function readable(channel: Channel): boolean {
  return !channel.waiting && channel.unread > 0;
}

/** Channels and DMs in the sidebar's order: the channels as they were made, then the DM chats that are not archived,
 * newest first. */
export function sidebarOrder(channels: Channel[]): Channel[] {
  const dms = channels.filter(channel => channel.kind === 'dm' && !channel.archived);
  dms.sort((a, b) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt));
  return [...channels.filter(channel => channel.kind === 'channel'), ...dms];
}

/**
 * What ⌘K lists for what has been typed: every channel and DM in the sidebar's order whose name, folder or (for a DM)
 * model holds it. `model` names a DM's model.
 */
export function jumpList(channels: Channel[], query: string, model: (channel: Channel) => string = () => ''): Channel[] {
  const typed = query.trim().toLowerCase();
  return sidebarOrder(channels).filter(channel => !typed
    || channel.name.toLowerCase().includes(typed)
    || (channel.folder ?? '').toLowerCase().includes(typed)
    || (channel.kind === 'dm' && model(channel).toLowerCase().includes(typed)));
}

/**
 * The waiting channel after the open one (`direction` 1) or before it (-1), going round the end. From none open it
 * starts at the first, or at the last going back. The open one itself is never the answer.
 */
export function nextWaiting(ordered: Channel[], currentId: string | null, direction: 1 | -1): Channel | null {
  const count = ordered.length;
  let at = ordered.findIndex(channel => channel.id === currentId);
  if (at < 0) at = direction > 0 ? -1 : count;
  for (let step = 1; step <= count; step++) {
    const candidate = ordered[(((at + direction * step) % count) + count) % count];
    if (candidate.id !== currentId && candidate.waiting) return candidate;
  }
  return null;
}

/** How long ago something was, as short as a list has room for: now, 4m, 3h, 2d, 5w. */
export function since(at: number, now: number): string {
  const minutes = Math.floor(Math.max(0, now - at) / 60000);
  if (minutes < 1) return 'now';
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  return days < 7 ? `${days}d` : `${Math.floor(days / 7)}w`;
}

/** Whether this computer stays awake: always, or while the agents of any of its chats work. */
export function staysAwake(keepAwake: KeepAwake, channels: Channel[] | undefined): boolean {
  return keepAwake === 'always' || (keepAwake === 'working' && !!channels?.some(channel => channel.working));
}
