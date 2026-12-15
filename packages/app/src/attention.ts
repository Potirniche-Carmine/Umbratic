import type {Channel} from './protocol';

/**
 * The one dot a channel or DM shows, the most pressing first: yellow while it waits on the person (the lead asked a
 * question, or the run stopped with an error), blue while a reply to them is unread, grey while its agents work.
 */
export type Dot = 'waiting' | 'unread' | 'working';

export function dot(channel: Channel): Dot | null {
  if (channel.waiting) return 'waiting';
  if (channel.unread > 0) return 'unread';
  return channel.working ? 'working' : null;
}

/** The dot of Home for every channel and DM: yellow before blue. Agents at work show none. */
export function summary(channels: Channel[]): 'waiting' | 'unread' | null {
  if (channels.some(channel => channel.waiting)) return 'waiting';
  return channels.some(channel => channel.unread > 0) ? 'unread' : null;
}

/** Yellow or blue: what waits to be looked at. */
export function outstanding(channel: Channel): boolean {
  return !!channel.waiting || channel.unread > 0;
}

/** Blue, which reading clears. A question stays until it is answered, and a stop until the person writes again. */
export function readable(channel: Channel): boolean {
  return !channel.waiting && channel.unread > 0;
}

/** One of Home's lists. */
export type HomeSection = {id: 'waiting' | 'unread' | 'working'; title: string; channels: Channel[]};

/**
 * Home's lists, each channel or DM in the first one it fits and a list left out while it is empty: what waits on the
 * person, what is unread, and what is at work. The first two have the newest reply first.
 */
export function homeSections(channels: Channel[]): HomeSection[] {
  const newest = (a: Channel, b: Channel) => (b.repliedAt ?? 0) - (a.repliedAt ?? 0);
  const sections: HomeSection[] = [
    {id: 'waiting', title: 'Needs you', channels: channels.filter(channel => channel.waiting).sort(newest)},
    {id: 'unread', title: 'Unread', channels: channels.filter(readable).sort(newest)},
    {id: 'working', title: 'Working', channels: channels.filter(channel => !outstanding(channel) && channel.working)},
  ];
  return sections.filter(section => section.channels.length > 0);
}

/** What a row of Home says beside a channel: why it waits on the person, or that its changes are still to be placed. */
export function homeNote(channel: Channel): string | null {
  if (channel.waiting) return channel.waiting === 'question' ? 'Question' : 'Stopped';
  switch (channel.landing?.status) {
    case 'ready': return 'Changes ready';
    case 'conflict': return 'Conflict';
    case 'pushBlocked': return 'Upload blocked';
    default: return null;
  }
}

/** Channels and DMs in the sidebar's order: the channels as they were made, then the DM chats, newest first. */
export function sidebarOrder(channels: Channel[]): Channel[] {
  const dms = channels.filter(channel => channel.kind === 'dm');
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
