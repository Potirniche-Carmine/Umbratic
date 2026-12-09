import type {Folder, Workstream} from './protocol';

/**
 * The one dot a workstream shows, the most pressing first: yellow while it waits on the person (the lead asked a
 * question, or the run stopped with an error), blue while a reply to them is unread, grey while its team works.
 */
export type Dot = 'waiting' | 'unread' | 'working';

export function dot(workstream: Workstream): Dot | null {
  if (workstream.waiting) return 'waiting';
  if (workstream.unread > 0) return 'unread';
  return workstream.working ? 'working' : null;
}

/** The dot of a folder's square, and of the logo for every folder: yellow before blue. A team at work shows none. */
export function summary(workstreams: Workstream[]): 'waiting' | 'unread' | null {
  if (workstreams.some(workstream => workstream.waiting)) return 'waiting';
  return workstreams.some(workstream => workstream.unread > 0) ? 'unread' : null;
}

/** Yellow or blue: what waits to be looked at. */
export function outstanding(workstream: Workstream): boolean {
  return !!workstream.waiting || workstream.unread > 0;
}

/** Blue, which reading clears. A question stays until it is answered, and a stop until the person writes again. */
export function readable(workstream: Workstream): boolean {
  return !workstream.waiting && workstream.unread > 0;
}

/** One of Home's lists. */
export type HomeSection = {id: 'waiting' | 'unread' | 'working' | 'recent'; title: string; workstreams: Workstream[]};

/** How many workstreams Home's last list goes back. */
const RECENT = 6;

/**
 * Home's lists, each workstream in the first one it fits and a list left out while it is empty: what waits on the
 * person, what is unread, whose team is at work, and the ones last replied in. All but the working ones have the
 * newest reply first.
 */
export function homeSections(workstreams: Workstream[]): HomeSection[] {
  const newest = (a: Workstream, b: Workstream) => (b.repliedAt ?? 0) - (a.repliedAt ?? 0);
  const quiet = workstreams.filter(workstream => !outstanding(workstream));
  const sections: HomeSection[] = [
    {id: 'waiting', title: 'Needs you', workstreams: workstreams.filter(workstream => workstream.waiting).sort(newest)},
    {id: 'unread', title: 'Unread', workstreams: workstreams.filter(readable).sort(newest)},
    {id: 'working', title: 'Working', workstreams: quiet.filter(workstream => workstream.working)},
    {id: 'recent', title: 'Recent', workstreams: quiet.filter(workstream => !workstream.working && workstream.repliedAt).sort(newest).slice(0, RECENT)},
  ];
  return sections.filter(section => section.workstreams.length > 0);
}

/** What a row of Home says beside a workstream: why it waits on the person, or that its changes are still to be placed. */
export function homeNote(workstream: Workstream): string | null {
  if (workstream.waiting) return workstream.waiting === 'question' ? 'Question' : 'Stopped';
  switch (workstream.landing?.status) {
    case 'ready': return 'Changes ready';
    case 'conflict': return 'Conflict';
    case 'pushBlocked': return 'Upload blocked';
    default: return null;
  }
}

/** Every workstream as the folders list them, folder by folder. */
export function inFolderOrder(folders: Folder[], workstreams: Workstream[]): Workstream[] {
  return folders.flatMap(folder => workstreams.filter(workstream => workstream.folderId === folder.id));
}

/** What ⌘K lists for what has been typed: every workstream in folder order whose name or folder's name holds it. */
export function jumpList(folders: Folder[], workstreams: Workstream[], query: string): Workstream[] {
  const typed = query.trim().toLowerCase();
  const names = new Map(folders.map(folder => [folder.id, folder.name.toLowerCase()]));
  return inFolderOrder(folders, workstreams).filter(workstream => !typed
    || workstream.name.toLowerCase().includes(typed) || (names.get(workstream.folderId) ?? '').includes(typed));
}

/**
 * The waiting workstream after the open one (`direction` 1) or before it (-1), going round the end. From no open
 * workstream it starts at the first, or at the last going back. The open one itself is never the answer.
 */
export function nextWaiting(ordered: Workstream[], currentId: string | null, direction: 1 | -1): Workstream | null {
  const count = ordered.length;
  let at = ordered.findIndex(workstream => workstream.id === currentId);
  if (at < 0) at = direction > 0 ? -1 : count;
  for (let step = 1; step <= count; step++) {
    const candidate = ordered[(((at + direction * step) % count) + count) % count];
    if (candidate.id !== currentId && candidate.waiting) return candidate;
  }
  return null;
}

/** A folder's square: the first letters of its name's first two words, or its first two letters. */
export function folderInitials(name: string): string {
  const words = name.split(/[-_\s.]+/u).filter(Boolean);
  if (!words.length) return '';
  const letters = (word: string) => Array.from(word);
  if (words.length > 1) return (letters(words[0])[0] + letters(words[1])[0]).toUpperCase();
  const [first, second = ''] = letters(words[0]);
  return first.toUpperCase() + second.toLowerCase();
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
