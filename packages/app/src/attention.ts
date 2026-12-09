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

/** Yellow or blue: what Home lists. */
export function outstanding(workstream: Workstream): boolean {
  return !!workstream.waiting || workstream.unread > 0;
}

/** Blue, which reading clears. A question stays until it is answered, and a stop until the person writes again. */
export function readable(workstream: Workstream): boolean {
  return !workstream.waiting && workstream.unread > 0;
}

/** Home's list: what waits on the person, then what is unread, each with the newest reply first. */
export function homeOrder(workstreams: Workstream[]): Workstream[] {
  return workstreams.filter(outstanding).sort((a, b) =>
    Number(!a.waiting) - Number(!b.waiting) || (b.repliedAt ?? 0) - (a.repliedAt ?? 0));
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
