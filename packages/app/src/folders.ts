import type {Channel, Project} from './protocol';

/** A path without the separators it may end with, as two paths to one folder are compared. */
function bare(path: string): string {
  return path.length > 1 ? path.replace(/[\\/]+$/, '') : path;
}

/** A channel's folders, the one it works in first. */
export function channelFolders(channel: Pick<Channel, 'folder' | 'extraFolders'>): string[] {
  return channel.folder ? [channel.folder, ...channel.extraFolders] : [];
}

/** The folders added to one chat only: its extra folders that are not its project's, which every chat there has. */
export function addedFolders(channel: Pick<Channel, 'folder' | 'extraFolders'>, project?: Pick<Project, 'folder' | 'extraFolders'> | null): string[] {
  const known = new Set([channel.folder, project?.folder, ...(project?.extraFolders ?? [])].flatMap(path => (path ? [bare(path)] : [])));
  return channel.extraFolders.filter(path => !known.has(bare(path)));
}

/** The folders with `path` at the end, unless it is one of them already. */
export function withFolder(folders: string[], path: string): string[] {
  return folders.some(folder => bare(folder) === bare(path)) ? folders : [...folders, path];
}

/** The folders without the one at `index`. Without the first, the next is the one the channel works in. */
export function withoutFolder(folders: string[], index: number): string[] {
  return folders.filter((_, at) => at !== index);
}

/** What the engine keeps of a list of folders: the first is the one the channel works in, the rest its extra folders. */
export function splitFolders(folders: string[]): {folder: string | null; extraFolders: string[]} {
  return {folder: folders[0] ?? null, extraFolders: folders.slice(1)};
}

/** A path with the person's home folder at its start written as `~`. */
export function shortPath(path: string, home?: string): string {
  if (!home) return path;
  const base = bare(home);
  if (path === base) return '~';
  return path.startsWith(`${base}/`) || path.startsWith(`${base}\\`) ? `~${path.slice(base.length)}` : path;
}

/** A path inside `root`, written from `root`. */
export function relativePath(root: string, path: string): string {
  const base = root.replace(/[\\/]+$/, '');
  if (path === base) return '.';
  return path.startsWith(`${base}/`) || path.startsWith(`${base}\\`) ? path.slice(base.length + 1) : path;
}
