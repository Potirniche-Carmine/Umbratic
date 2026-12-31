import type {Message, MessageImage, Step} from './protocol';
import {namesFile} from './syntax';

/** A step of an agent's log, with what its command printed when it ran one, and when it started a sub-agent of its
 * CLI's own, what that sub-agent did. */
export type StepRow = {step: Step; output?: Step; inner?: StepRow[]};

const NO_PICTURES: MessageImage[] = [];

/** How long work took, as the line in the chat says it: "42s", "2m 14s", "1h 3m". */
export function took(ms: number): string {
  const seconds = Math.max(1, Math.round(ms / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return seconds % 60 ? `${minutes}m ${seconds % 60}s` : `${minutes}m`;
  return minutes % 60 ? `${Math.floor(minutes / 60)}h ${minutes % 60}m` : `${Math.floor(minutes / 60)}h`;
}

/** The end of what a command printed, when it is longer than `most` lines, and how many lines it has in all. */
export function outputEnd(output: string, most: number): {text: string; lines: number; cut: boolean} {
  // Pre-tokenize each code line once per diff load using the single-line tokenizer (no cache thrashing or re-lexing).
  const lines = output.split('\n');
  if (lines.length <= most) return {text: output, lines: lines.length, cut: false};
  return {text: lines.slice(-most).join('\n'), lines: lines.length, cut: true};
}

/** Whether a tool step ran a command: it says so, or was given something that is not a list of files. */
function ranCommand(step: Step): boolean {
  if (step.body.startsWith('Running ')) return true;
  if (!step.detail) return false;
  return step.detail.split('\n').some(line => {
    const t = line.trim();
    return Boolean(t) && !namesFile(t);
  });
}

function attachOutputs(rows: StepRow[], outputs: Step[]) {
  // The tools told just before, which have nothing printed yet.
  let from = rows.length;
  while (from > 0 && rows.at(from - 1)?.step.kind === 'tool' && !rows.at(from - 1)?.output) from--;
  const recentTools = rows.slice(from);
  const commands = recentTools.filter(r => ranCommand(r.step));
  // The lead's turn under way, and each worker's on a task being worked on: where the CLIs' own sub-agents and to-dos are.
  const targets = commands.length >= outputs.length
    ? commands.slice(-outputs.length)
    : recentTools.slice(-Math.min(recentTools.length, outputs.length));
  let idx = 0;
  for (const target of targets) target.output = outputs.at(idx++);
  for (let i = idx; i < outputs.length; i++) {
    const extra = outputs.at(i);
    if (extra) rows.push({step: extra});
  }
}

function pairRows(steps: Step[]): StepRow[] {
  const rows: StepRow[] = [];
  let at = 0;
  while (at < steps.length) {
    const step = steps.at(at);
    if (!step) break;
    if (step.kind !== 'output') {
      rows.push({step});
      at++;
      continue;
    }
    let end = at;
    while (end < steps.length && steps.at(end)?.kind === 'output') end++;
    attachOutputs(rows, steps.slice(at, end));
    at = end;
  }
  return rows;
}

/** The pictures a step shows under its line: those a tool looked at, as the engine kept them, and none for any other
 * step. */
export function stepPictures(step: Step): MessageImage[] {
  return step.kind === 'tool' && step.images?.length ? step.images : NO_PICTURES;
}

/**
 * An agent's steps as its log draws them: what a command printed goes with the command, and what a sub-agent of its
 * CLI's own did goes under the step that started it. A sub-agent's step whose start is not in `steps`, as on a page
 * of a long log, stands with the agent's own.
 */
export function stepRows(steps: Step[]): StepRow[] {
  const calls = new Set(steps.map(s => s.call).filter((c): c is string => Boolean(c)));
  if (!calls.size) return pairRows(steps);
  const own: Step[] = [];
  const within = new Map<string, Step[]>();
  for (const step of steps) {
    if (!step.within || !calls.has(step.within) || step.within === step.call) own.push(step);
    else {
      const list = within.get(step.within) ?? [];
      list.push(step);
      within.set(step.within, list);
    }
  }
  const nest = (list: Step[]): StepRow[] => pairRows(list).map(row => {
    const inner = row.step.call ? within.get(row.step.call) : undefined;
    if (inner && row.step.call) {
      within.delete(row.step.call);
      row.inner = nest(inner);
    }
    return row;
  });
  return nest(own);
}

/**
 * A message of a turn that the agent's steps are split around: its `seq`, and for what the person wrote, when
 * they wrote it. A step comes after it when its turn began after it, or, for the person's, when it was taken after
 * they wrote it: what they write while the agent works lands between the steps it was written between.
 */
export type Mark = {seq: number; at?: number};

/** One mark for each message, the same each time the chat is built again, so the work drawn between two messages is
 * not drawn again only because a message came in after it. */
const MARKS = new WeakMap<Message, Mark>();
const ANSWERS_HANDLE = 'answers';

export function markOf(message: Message): Mark {
  let mark = MARKS.get(message);
  if (!mark) {
    mark = message.from === 'user' || message.from === ANSWERS_HANDLE ? {seq: message.seq, at: message.at} : {seq: message.seq};
    MARKS.set(message, mark);
  }
  return mark;
}

/** Whether a step came after a message of its turn. */
export function stepAfter(step: Step, mark: Mark): boolean {
  return step.after >= mark.seq || (mark.at !== undefined && step.at >= mark.at);
}

/** What the agent did after `from` and before `to`, in order; a missing end is open. */
export function stepsBetween(steps: Step[], from: Mark | null, to: Mark | null): Step[] {
  return steps.filter(step => (!from || stepAfter(step, from)) && (!to || !stepAfter(step, to)));
}
