import type {Step, StepAct} from './protocol';
import type {StepRow} from './runs';
import {namesFile} from './syntax';

/** A part of an agent's log: something it wrote, or a stretch of tools between two such. */
export type Stretch =
  | {type: 'said'; key: string; row: StepRow}
  | {type: 'tools'; key: string; rows: StepRow[]};

/** An agent's log rows as stretches: each thing it wrote by itself, and the tools it used between them together. */
export function stretches(rows: StepRow[]): Stretch[] {
  const out: Stretch[] = [];
  let tools: StepRow[] | null = null;
  for (const row of rows) {
    if (row.step.kind === 'text') {
      tools = null;
      out.push({type: 'said', key: `said-${row.step.id}`, row});
    } else if (tools) {
      tools.push(row);
    } else {
      tools = [row];
      out.push({type: 'tools', key: `tools-${row.step.id}`, rows: tools});
    }
  }
  return out;
}

const BODY_ACTS: readonly [string, StepAct][] = [
  ['Reading ', 'read'],
  ['Editing ', 'edit'],
  ['Writing ', 'edit'],
  ['Running ', 'run'],
  ['Searching the web', 'web'],
  ['Searching', 'search'],
  ['Added task ', 'taskAdded'],
  ['Started task ', 'taskStarted'],
  ['Completed task ', 'taskCompleted'],
];

/** What kind of thing a step did: as the engine says, or for a step kept before it said, as its words read. */
export function actOf(row: StepRow): StepAct {
  const {step} = row;
  if (step.act) return step.act;
  if (step.kind === 'output' || row.output) return 'run';
  if (step.body === 'Working with a sub-agent') return 'agent';
  for (const [prefix, act] of BODY_ACTS) if (step.body.startsWith(prefix)) return act;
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
  if (step.detail) {
    const out = step.detail.split('\n').map(l => l.trim()).filter(p => Boolean(p) && namesFile(p)).map(baseName);
    if (out.length) return out;
  }
  const space = step.body.indexOf(' ');
  const named = space > 0 ? step.body.slice(space + 1).trim() : '';
  return named && namesFile(named) ? [baseName(named)] : [];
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

function describeAct(act: StepAct, count: number, files: Map<StepAct, Set<string>>): string {
  if (act === 'read' || act === 'edit') {
    const verb = act === 'read' ? 'read' : 'edited';
    const named = count <= 2 ? [...(files.get(act) ?? [])] : [];
    if (named.length && named.every(name => !name.startsWith('\0'))) return `${verb} ${named.join(' and ')}`;
    return count === 1 ? `${verb} a file` : `${verb} ${count} files`;
  }
  const [once, more] = SAID[act];
  return count === 1 ? once : more(count);
}

/** The line that sums up a stretch of tool steps, in the order each kind of action first comes. */
export function summary(rows: StepRow[]): string {
  const order: StepAct[] = [];
  const counts = new Map<StepAct, number>();
  const files = new Map<StepAct, Set<string>>();
  for (const row of rows) {
    const act = actOf(row);
    if (!counts.has(act)) order.push(act);
    if (act === 'read' || act === 'edit') {
      const seen = files.get(act) ?? new Set<string>();
      const named = filesOf(row.step);
      for (const name of named.length ? named : [`\0${row.step.id}`]) seen.add(name);
      files.set(act, seen);
      counts.set(act, seen.size);
    } else {
      counts.set(act, (counts.get(act) ?? 0) + 1);
    }
  }
  const line = order.map(act => describeAct(act, counts.get(act) ?? 0, files)).join(', ');
  return line.charAt(0).toUpperCase() + line.slice(1);
}
