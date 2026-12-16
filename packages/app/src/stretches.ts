import type {Step, StepAct} from './protocol';
import type {StepRow} from './runs';
import {namesFile} from './syntax';

/**
 * A part of an agent's log as it draws: something the agent wrote, or a stretch of the tools it used between two such,
 * which one line sums up. `key` is the id of its first step, the same for as long as the stretch grows.
 */
export type Stretch =
  | {type: 'said'; key: string; row: StepRow}
  | {type: 'tools'; key: string; rows: StepRow[]};

/** An agent's log rows as stretches: each thing it wrote by itself, and the tools it used between them together. */
export function stretches(rows: StepRow[]): Stretch[] {
  const out: Stretch[] = [];
  let tools: StepRow[] | null = null;
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    if (row.step.kind === 'text') {
      tools = null;
      out.push({type: 'said', key: `said-${row.step.id}`, row});
      continue;
    }
    if (tools) tools.push(row);
    else {
      tools = [row];
      out.push({type: 'tools', key: `tools-${row.step.id}`, rows: tools});
    }
  }
  return out;
}

/** What kind of thing a step did: as the engine says, or for a step kept before it said, as its words read. */
export function actOf(row: StepRow): StepAct {
  const step = row.step;
  if (step.act) return step.act;
  if (step.kind === 'output' || row.output) return 'run';
  const body = step.body;
  if (body.startsWith('Reading ')) return 'read';
  if (body.startsWith('Editing ') || body.startsWith('Writing ')) return 'edit';
  if (body.startsWith('Running ')) return 'run';
  if (body.startsWith('Searching the web')) return 'web';
  if (body.startsWith('Searching')) return 'search';
  if (body === 'Working with a sub-agent') return 'agent';
  if (body.startsWith('Added task ')) return 'taskAdded';
  if (body.startsWith('Started task ')) return 'taskStarted';
  if (body.startsWith('Completed task ')) return 'taskCompleted';
  return 'other';
}

/** The last part of a path: its file's name. */
function baseName(path: string): string {
  const cut = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  return cut >= 0 ? path.slice(cut + 1) : path;
}

/** The names of the files a step read or changed: those it was given, or the one its words name. Empty for a step
 * that names none. */
function filesOf(step: Step): string[] {
  const out: string[] = [];
  if (step.detail) {
    for (const line of step.detail.split('\n')) {
      const path = line.trim();
      if (path && namesFile(path)) out.push(baseName(path));
    }
    if (out.length) return out;
  }
  const space = step.body.indexOf(' ');
  const named = space > 0 ? step.body.slice(space + 1).trim() : '';
  return named && namesFile(named) ? [baseName(named)] : out;
}

/** How each kind of action reads in the line, past tense: done once, and done `count` times. */
const SAID: Record<Exclude<StepAct, 'read' | 'edit'>, [string, (count: number) => string]> = {
  run: ['ran a command', count => `ran ${count} commands`],
  search: ['searched the folder', count => `searched the folder ${count} times`],
  web: ['searched the web', count => `searched the web ${count} times`],
  agent: ['ran a subagent', count => `ran ${count} subagents`],
  agentDone: ['a subagent ended', count => `${count} subagents ended`],
  taskAdded: ['added task', count => `added task ${count} times`],
  taskStarted: ['started task', count => `started task ${count} times`],
  taskCompleted: ['completed task', count => `completed task ${count} times`],
  other: ['used a tool', count => `used ${count} tools`],
};

/**
 * The line that sums up a stretch of tool steps, in the order each kind of action first comes: "Read app.ts, ran 3
 * commands", "Edited a.ts and b.ts", "Edited 6 files", "Added task 3 times". A file read or changed again counts once.
 */
export function summary(rows: StepRow[]): string {
  const order: StepAct[] = [];
  const counts = new Map<StepAct, number>();
  const files = new Map<StepAct, Set<string>>();
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    const act = actOf(row);
    if (!counts.has(act)) order.push(act);
    if (act === 'read' || act === 'edit') {
      const named = filesOf(row.step);
      let seen = files.get(act);
      if (!seen) files.set(act, seen = new Set());
      // A step that names no file counts as one file of its own.
      if (named.length) for (const name of named) seen.add(name);
      else seen.add(`\0${row.step.id}`);
      counts.set(act, seen.size);
    } else counts.set(act, (counts.get(act) ?? 0) + 1);
  }
  const parts = order.map(act => {
    const count = counts.get(act) ?? 0;
    if (act === 'read' || act === 'edit') {
      const verb = act === 'read' ? 'read' : 'edited';
      // One file or two are named; more are counted.
      const named = count <= 2 ? [...(files.get(act) ?? [])] : [];
      if (named.length && named.every(name => !name.startsWith('\0'))) return `${verb} ${named.join(' and ')}`;
      return count === 1 ? `${verb} a file` : `${verb} ${count} files`;
    }
    const [once, more] = SAID[act];
    return count === 1 ? once : more(count);
  });
  const line = parts.join(', ');
  return line.charAt(0).toUpperCase() + line.slice(1);
}
