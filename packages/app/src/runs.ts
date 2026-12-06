import type {Message, Step} from './protocol';
import {roleLabel} from './team';

/** Everything one request set off, in the order it was written. */
export type Run = {id: string; messages: Message[]};

/** The workstream's messages grouped by run, runs in the order they started. */
export function groupRuns(messages: Message[]): Run[] {
  const runs = new Map<string, Run>();
  for (const message of [...messages].sort((a, b) => a.seq - b.seq)) {
    let run = runs.get(message.runId);
    if (!run) { run = {id: message.runId, messages: []}; runs.set(message.runId, run); }
    run.messages.push(message);
  }
  return [...runs.values()];
}

const lead = (handle: string) => handle !== 'orchestrator' && handle !== 'user';

/** The sub-agents a run's delegation went through, in the order they first appear. */
export function subAgents(run: Run): string[] {
  const out: string[] = [];
  for (const message of run.messages) {
    if (message.main) continue;
    for (const handle of [message.from, ...message.to]) if (lead(handle) && !out.includes(handle)) out.push(handle);
  }
  return out;
}

/** One sub-agent's thread in a run: what it was handed, what it said, and what was said back to it. */
export function thread(run: Run, handle: string): Message[] {
  return run.messages.filter(message => !message.main && (message.from === handle || message.to.includes(handle)));
}

/** QA's verdict on the run: passed when the last review of every reviewed worker passed. Null without reviews. */
export function review(run: Run): {passed: boolean; by: string} | null {
  const reviews = run.messages.filter(message => message.kind === 'review');
  if (!reviews.length) return null;
  const last = new Map<string, Message>();
  for (const item of reviews) last.set(item.to[0] ?? '', item);
  const passed = [...last.values()].every(item => item.verdict === 'pass');
  return {passed, by: reviews[reviews.length - 1].author?.name ?? 'QA'};
}

/** "3 sub-agent threads · QA passed by Codex". */
export function pillText(run: Run): string {
  const count = subAgents(run).length;
  const verdict = review(run);
  const threads = `${count} sub-agent thread${count === 1 ? '' : 's'}`;
  if (!verdict) return threads;
  return verdict.passed ? `${threads} · QA passed by ${verdict.by}` : `${threads} · QA found problems`;
}

/** The main message the run's pill sits under: its last answer, when the run delegated anything. */
export function pillAnchor(run: Run): string | null {
  if (!run.messages.some(message => !message.main)) return null;
  const answers = run.messages.filter(message => message.main && message.from !== 'user');
  return answers.length ? answers[answers.length - 1].id : null;
}

const who = (handle: string) => (handle === 'user' ? 'You' : roleLabel(handle));

/** The gray line over a message in a thread, saying what it is. In the thread of `reader`, a report it was given
 * says who wrote it, and a review it wrote says whose work it is of. */
export function caption(message: Message, reader?: string): {text: string; tone: 'plain' | 'pass' | 'fail' | 'error'} {
  const others = (handles: string[]) => handles.map(who).join(', ');
  switch (message.kind) {
    case 'task': return {text: `Task from ${who(message.from)}`, tone: 'plain'};
    case 'report': return {text: reader && message.to.includes(reader) ? `Report from ${who(message.from)}` : `Report to ${others(message.to)}`, tone: 'plain'};
    case 'review': {
      const review = message.from === reader ? `Review of ${others(message.to)}` : 'QA review';
      return message.verdict === 'pass' ? {text: `${review} · Passed`, tone: 'pass'} : {text: `${review} · Sent back`, tone: 'fail'};
    }
    case 'error': return {text: 'Error', tone: 'error'};
    default: return {text: `${who(message.from)} to ${message.to.map(who).join(', ')}`, tone: 'plain'};
  }
}

/** A review as the threads show it: without its `VERDICT:` line, the last one, which the line over it already says.
 * A verdict line that says more than the verdict stays. */
export function reviewBody(body: string): string {
  const lines = body.split('\n');
  const bare = lines.map(line => line.trim().replace(/^[*`_# ]+|[*`_# ]+$/g, ''));
  let at = bare.length - 1;
  while (at >= 0 && !/^VERDICT/i.test(bare[at])) at--;
  if (at >= 0 && /^VERDICT[:*` ]*(PASS|FAIL)[.!]?$/i.test(bare[at])) lines.splice(at, 1);
  return lines.join('\n').trim();
}

/**
 * The message body as a sub-agent thread card shows it: strips redundant routing lines that the card header already
 * states (such as a standalone `@qa` line at the top of a report, or a bare `VERDICT:` line at the end of a review).
 */
export function threadBody(message: Message): string {
  if (message.kind === 'review') return reviewBody(message.body);
  if (message.kind !== 'report' && message.kind !== 'task') return message.body;
  const targets = new Set(message.to.map(handle => handle.toLowerCase()));
  if (!targets.size) return message.body;
  const lines = message.body.replace(/\r\n?/g, '\n').split('\n');
  while (lines.length && !lines[0].trim()) lines.shift();
  if (!lines.length) return '';
  const leadLine = lines[0].trim().replace(/^[*`_]+|[*`_]+$/g, '');
  const solo = /^@([A-Za-z][\w-]*)[:.,]?$/.exec(leadLine);
  if (solo && targets.has(solo[1].toLowerCase())) {
    lines.shift();
    return lines.join('\n').trim();
  }
  const inlineLead = /^@([A-Za-z][\w-]*)[:,]?\s+(.*)$/.exec(lines[0].trim());
  if (inlineLead && targets.has(inlineLead[1].toLowerCase())) {
    lines[0] = inlineLead[2];
    return lines.join('\n').trim();
  }
  return message.body.trim();
}

/** A part of an agent's log: a message of its thread, or what it did between two of them. `key` is the same for
 * as long as the work is in the log. */
export type LogItem = {type: 'message'; message: Message} | {type: 'work'; key: string; steps: Step[]};

/** One sub-agent's whole log in a run: its thread, with what it did in each turn where it did it. */
export function agentLog(run: Run, handle: string, steps: Step[]): LogItem[] {
  const did = steps.filter(step => step.runId === run.id && step.handle === handle).sort((a, b) => a.id - b.id);
  const items: LogItem[] = [];
  let next = 0;
  let last = 'start';
  // A step comes after the message that was the newest when its turn began.
  const work = (before: number) => {
    const from = next;
    while (next < did.length && did[next].after < before) next++;
    if (next > from) items.push({type: 'work', key: `after-${last}`, steps: did.slice(from, next)});
  };
  for (const message of thread(run, handle)) {
    work(message.seq);
    items.push({type: 'message', message});
    last = message.id;
  }
  work(Infinity);
  return items;
}

/** The end of what a command printed, when it is longer than `most` lines, and how many lines it has in all. */
export function outputEnd(output: string, most: number): {text: string; lines: number; cut: boolean} {
  const lines = output.split('\n');
  return lines.length > most ? {text: lines.slice(-most).join('\n'), lines: lines.length, cut: true} : {text: output, lines: lines.length, cut: false};
}
