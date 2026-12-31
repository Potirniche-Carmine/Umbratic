import type {Channel, KeepAwake, Project} from './protocol';

/**
 * The one dot a chat or direct chat shows, the most pressing first: yellow while it waits on the person (the lead asked
 * a question, or the run stopped with an error), blue while a reply to them is unread, grey while its agents work.
 */
export type Dot = 'waiting' | 'unread' | 'working';

export function dot(channel: Channel): Dot | null {
  if (channel.waiting) return 'waiting';
  if (channel.unread > 0) return 'unread';
  return channel.working || channel.tasksPaused ? 'working' : null;
}

/** The dot of the Board for every chat and direct chat that is not archived: yellow before blue. Agents at work show none. */
export function summary(channels: Channel[]): 'waiting' | 'unread' | null {
  if (channels.some(channel => channel.waiting && !channel.archived)) return 'waiting';
  return channels.some(channel => channel.unread > 0 && !channel.archived) ? 'unread' : null;
}

/** Yellow or blue: what waits to be looked at. */
export function outstanding(channel: Channel): boolean {
  return Boolean(channel.waiting) || channel.unread > 0;
}

/** Blue, which reading clears. A question stays until answered, and a stop until the person writes again. */
export function readable(channel: Channel): boolean {
  return !channel.waiting && channel.unread > 0;
}

/** Non-archived chats in project order: each project's team chats newest first, then direct chats newest first. */
export function sidebarOrder(channels: Channel[], projects: Project[]): Channel[] {
  const byProject = new Map<string, {chats: Channel[]; direct: Channel[]}>();
  for (const channel of channels) {
    if (channel.archived) continue;
    let group = byProject.get(channel.projectId);
    if (!group) {
      group = {chats: [], direct: []};
      byProject.set(channel.projectId, group);
    }
    (channel.kind === 'dm' ? group.direct : group.chats).push(channel);
  }
  const newest = (a: Channel, b: Channel) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt);
  const out: Channel[] = [];
  for (const project of projects) {
    const group = byProject.get(project.id);
    if (!group) continue;
    group.chats.sort(newest);
    group.direct.sort(newest);
    out.push(...group.chats, ...group.direct);
  }
  return out;
}

/**
 * What ⌘K lists for what has been typed: every non-archived chat in the sidebar's order whose name, project name,
 * folder or (for a direct chat) model holds it. `model` names a direct chat's model.
 */
export function jumpList(channels: Channel[], projects: Project[], query: string, model: (channel: Channel) => string = () => ''): Channel[] {
  /** The person edited the field: the model's writing ends with the words as they are; a browser's words go after
   * the edit. */
  const typed = query.trim().toLowerCase();
  const projectName = new Map(projects.map(project => [project.id, project.name.toLowerCase()]));
  return sidebarOrder(channels, projects).filter(channel => !typed
    || channel.name.toLowerCase().includes(typed)
    || (projectName.get(channel.projectId) ?? '').includes(typed)
    || (channel.folder ?? '').toLowerCase().includes(typed)
    || (channel.kind === 'dm' && model(channel).toLowerCase().includes(typed)));
}

/**
 * The waiting chat after the open one (`direction` 1) or before it (-1), going round the end. From none open it
 * starts at the first, or at the last going back. The open one itself is never the answer.
 */
export function nextWaiting(ordered: Channel[], currentId: string | null, direction: 1 | -1): Channel | null {
  /** How many steps are under a step, all the way down. */
  const count = ordered.length;
  let at = ordered.findIndex(channel => channel.id === currentId);
  if (at < 0) at = direction > 0 ? -1 : count;
  for (let step = 1; step <= count; step++) {
    const candidate = ordered.at((((at + direction * step) % count) + count) % count);
    if (candidate && candidate.id !== currentId && candidate.waiting) return candidate;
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

/** Whether this computer stays awake: always, or while any chat's agents work. */
export function staysAwake(keepAwake: KeepAwake, channels: Channel[] | undefined): boolean {
  return keepAwake === 'always' || (keepAwake === 'working' && Boolean(channels?.some(channel => channel.working)));
}
