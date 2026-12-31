import {lastAt} from './projects';
import type {Channel, Project} from './protocol';

const DAY_MS = 24 * 60 * 60 * 1000;
/** How many days after archiving the engine deletes a chat. */
export const ARCHIVE_DELETE_DAYS = 30;
export const ARCHIVE_DELETE_MS = ARCHIVE_DELETE_DAYS * DAY_MS;
/** Once there are at least this many archived chats, the Archived page shows a name filter field. */
export const ARCHIVED_FILTER_MIN = 8;

export const AUTO_ARCHIVE_CHOICES: readonly {hours: number; label: string}[] = [
  {hours: 24, label: '24 hours'}, {hours: 48, label: '48 hours'}, {hours: 72, label: '72 hours'}, {hours: 0, label: 'Never'},
];

export const autoArchiveLabel = (hours: number) => AUTO_ARCHIVE_CHOICES.find(item => item.hours === hours)?.label ?? `${hours} hours`;
export const autoArchiveCaption = (hours: number) => (hours === 0
  ? 'We strongly recommend archiving. It keeps your lists clear, Umbratic faster and saves storage.'
  : 'Recommended. Keeps your lists clear and saves storage. Archived chats are deleted after 30 days.');

/** Whole days left before an archived chat is deleted (0 on the last day or past due), or null when `archivedAt` is missing. */
export function daysUntilDelete(archivedAt: number | null | undefined, now: number): number | null {
  if (archivedAt == null || !Number.isFinite(archivedAt)) return null;
  const remaining = archivedAt + ARCHIVE_DELETE_MS - now;
  return remaining <= 0 ? 0 : Math.ceil(remaining / DAY_MS);
}

/** Short label shown at the right of an archived chat row, or null when `archivedAt` is missing or the engine keeps the
 * chat past its day, as it does while it has work saved nowhere else. */
export function deletedInLabel(archivedAt: number | null | undefined, now: number): string | null {
  const days = daysUntilDelete(archivedAt, now);
  if (days === null || archivedAt == null || now > archivedAt + ARCHIVE_DELETE_MS + DAY_MS) return null;
  if (days === 0) return 'Deleted today';
  if (days === 1) return 'Deleted in 1 day';
  return `Deleted in ${days} days`;
}

const archivedTime = (channel: Channel) => channel.archivedAt ?? lastAt(channel);

export type ArchivedGroup = {projectId: string; projectName: string; items: Channel[]};

/** Every archived chat matching `query`, grouped by project with `openProjectId` first and newest archived first within each group. */
export function archivedGroups(channels: Channel[], projects: Project[], openProjectId: string | null, query = ''): ArchivedGroup[] {
  const needle = query.trim().toLowerCase();
  const byProject = new Map<string, Channel[]>();
  for (const channel of channels) {
    if (!channel.archived || (needle && !channel.name.toLowerCase().includes(needle))) continue;
    const bucket = byProject.get(channel.projectId) ?? [];
    bucket.push(channel);
    byProject.set(channel.projectId, bucket);
  }
  if (!byProject.size) return [];
  const projectNames = new Map(projects.map(p => [p.id, p.name]));
  const orderedIds: string[] = [];
  const seen = new Set<string>();
  const push = (id: string) => { if (!seen.has(id) && byProject.has(id)) {
    seen.add(id);
    orderedIds.push(id);
  } };
  if (openProjectId) push(openProjectId);
  for (const p of projects) push(p.id);
  for (const id of byProject.keys()) push(id);
  return orderedIds.map(projectId => ({
    projectId,
    projectName: projectNames.get(projectId) ?? projectId,
    items: (byProject.get(projectId) ?? []).sort((a, b) => archivedTime(b) - archivedTime(a)),
  }));
}

export type ArchivedRowEntry =
  | {kind: 'header'; key: string; projectId: string; projectName: string}
  | {kind: 'chat'; key: string; channel: Channel};

/** Flattens grouped archived chats into rows suitable for a virtualized list. */
export function flattenArchivedGroups(groups: ArchivedGroup[]): ArchivedRowEntry[] {
  const rows: ArchivedRowEntry[] = [];
  for (const group of groups) {
    rows.push({kind: 'header', key: `h:${group.projectId}`, projectId: group.projectId, projectName: group.projectName});
    for (const channel of group.items) rows.push({kind: 'chat', key: channel.id, channel});
  }
  return rows;
}
