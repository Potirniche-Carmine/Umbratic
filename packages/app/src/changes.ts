import {formatDiffSummary} from './landing';
import type {TaskLanding} from './protocol';

/** What the person can do with a finished task's changes from the line under it. */
export type ChangesAction = 'view' | 'apply' | 'undo' | 'push' | 'openPr';

/** One part of the line after its summary: a button, or words that say what was done. */
export type ChangesPart = {action?: ChangesAction; label: string};

/** "Changed 4 files · +120 −8", or "Not applied · …" while git would not take them. */
export function changesSummary(landing: TaskLanding): string {
  const counts = formatDiffSummary(landing.filesChanged, landing.insertions, landing.deletions);
  return landing.status === 'blocked' ? `Not applied · ${counts}` : `Changed ${counts}`;
}

/** The parts after the summary, in order. Without a commit (a folder that is not a git repository) there is nothing
 * to undo, push or open a pull request for. */
export function changesParts(landing: TaskLanding): ChangesPart[] {
  if (landing.status === 'blocked') return [{action: 'apply', label: 'Try again'}];
  const parts: ChangesPart[] = [{action: 'view', label: 'View'}];
  if (!landing.commit) return parts;
  const undone = landing.status === 'undone';
  parts.push(undone ? {label: 'Undone'} : {action: 'undo', label: 'Undo'});
  if (landing.remoteLabel && !undone) {
    parts.push(landing.status === 'pushed' ? {label: `Pushed to ${landing.remoteLabel}`} : {action: 'push', label: 'Push'});
  }
  if (landing.prUrl) parts.push({action: 'openPr', label: 'View PR'});
  else if (landing.remoteLabel && !undone) parts.push({action: 'openPr', label: 'Open PR'});
  return parts;
}

/** What one line of a unified diff is. */
export type DiffLineKind = 'file' | 'meta' | 'hunk' | 'add' | 'remove' | 'context';

export type DiffLine = {kind: DiffLineKind; text: string; path?: string};

/** A unified diff, line by line: a file's header carries its path, so its lines can be coloured as its language. Git's
 * `index`, `---` and `+++` lines are left out. */
export function diffLines(diff: string): DiffLine[] {
  const out: DiffLine[] = [];
  let inHeader = false;
  for (const text of diff.replace(/\n$/, '').split('\n')) {
    if (text.startsWith('diff --git ')) {
      const match = / b\/(.+)$/.exec(text);
      out.push({kind: 'file', text: match ? match[1] : text.slice(11), path: match?.[1]});
      inHeader = true;
    } else if (inHeader && !text.startsWith('@@')) {
      // Git's own header lines say nothing a person reads, but that a file is binary.
      if (text.startsWith('Binary files')) out.push({kind: 'meta', text: 'Binary file'});
    } else if (text.startsWith('@@')) {
      inHeader = false;
      out.push({kind: 'hunk', text});
    } else if (text.startsWith('+')) {
      out.push({kind: 'add', text});
    } else if (text.startsWith('-')) {
      out.push({kind: 'remove', text});
    } else {
      out.push({kind: 'context', text});
    }
  }
  return out;
}
