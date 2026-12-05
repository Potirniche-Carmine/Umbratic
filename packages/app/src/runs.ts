import type {Message} from './protocol';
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

/** The gray line over a message in a thread, saying what it is. */
export function caption(message: Message): {text: string; tone: 'plain' | 'pass' | 'fail' | 'error'} {
  switch (message.kind) {
    case 'task': return {text: `Task from ${who(message.from)}`, tone: 'plain'};
    case 'report': return {text: `Report to ${message.to.map(who).join(', ')}`, tone: 'plain'};
    case 'review': return message.verdict === 'pass' ? {text: 'QA review · Passed', tone: 'pass'} : {text: 'QA review · Sent back', tone: 'fail'};
    case 'error': return {text: 'Error', tone: 'error'};
    default: return {text: `${who(message.from)} to ${message.to.map(who).join(', ')}`, tone: 'plain'};
  }
}
