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

/** Whether it is one of the team the lead hands work to. */
const led = (handle: string) => handle !== 'lead' && handle !== 'user';

/** The sub-agents a run's delegation went through, in the order they first appear. */
export function subAgents(run: Run): string[] {
  const out: string[] = [];
  for (const message of run.messages) {
    if (message.main) continue;
    for (const handle of [message.from, ...message.to]) if (led(handle) && !out.includes(handle)) out.push(handle);
  }
  return out;
}

/** One sub-agent's thread in a run: what it was handed, what it said, and what was said back to it. */
export function thread(run: Run, handle: string): Message[] {
  return run.messages.filter(message => !message.main && (message.from === handle || message.to.includes(handle)));
}

/** The reviewer's verdict on the run: passed when the last review of every reviewed worker passed. Null without reviews. */
export function review(run: Run): {passed: boolean; by: string} | null {
  const reviews = run.messages.filter(message => message.kind === 'review');
  if (!reviews.length) return null;
  const last = new Map<string, Message>();
  for (const item of reviews) last.set(item.to[0] ?? '', item);
  const passed = [...last.values()].every(item => item.verdict === 'pass');
  return {passed, by: reviews[reviews.length - 1].author?.name ?? 'Reviewer'};
}

/** "Worker 1", "Worker 1 and Worker 2", "Worker 1, Worker 2 and Worker 3". */
export function names(handles: string[]): string {
  const labels = handles.map(roleLabel);
  return labels.length < 2 ? labels.join('') : `${labels.slice(0, -1).join(', ')} and ${labels[labels.length - 1]}`;
}

/** What the main chat shows of a run: what was written to the person and by them, and between those a line for
 * each step the team took. A line opens the log of the agent it is about, or the run's threads for several. */
export type Moment =
  | {type: 'message'; message: Message}
  | {type: 'step'; key: string; text: string; handles: string[]};

const WORKER_QUESTION = /^(?:[*_`#>\s]*)(?:@lead(?:[*_`#>:,—–\-\s]+))?QUESTION[*_` ]*:/i;
const WORKER_BLOCKED = /^\s*[*_`#>]*\s*BLOCKED\b/i;

/** A run as the main chat shows it. A step is only ever added at the end, so what is above it holds still. */
export function timeline(run: Run): Moment[] {
  const out: Moment[] = [];
  let starting: Extract<Moment, {type: 'step'}> | null = null;
  const step = (message: Message, text: string, handle: string) => out.push({type: 'step', key: message.id, text, handles: [handle]});
  for (const message of run.messages) {
    if (message.kind !== 'task') starting = null;
    if (message.main) { out.push({type: 'message', message}); continue; }
    const [to = ''] = message.to;
    switch (message.kind) {
      case 'task':
        // The tasks of one round, handed out together, are one line.
        if (!starting) { starting = {type: 'step', key: message.id, text: '', handles: []}; out.push(starting); }
        if (!starting.handles.includes(to)) starting.handles.push(to);
        starting.text = `${names(starting.handles)} started`;
        break;
      case 'report':
        if (to === 'reviewer') step(message, `${roleLabel(message.from)} sent its work to the reviewer`, message.from);
        else if (to === 'lead' && WORKER_QUESTION.test(message.body)) step(message, `${roleLabel(message.from)} asked the lead a question`, message.from);
        else if (WORKER_BLOCKED.test(message.body)) step(message, `${roleLabel(message.from)} says the task has to change`, message.from);
        else step(message, `${roleLabel(message.from)} finished`, message.from);
        break;
      case 'review':
        step(message, message.verdict === 'pass' ? `The reviewer passed ${roleLabel(to)}'s work` : `The reviewer sent ${roleLabel(to)}'s work back`, to);
        break;
      case 'error':
        if (message.from === 'reviewer' && led(to)) step(message, `The reviewer could not check ${roleLabel(to)}'s work`, 'reviewer');
        else step(message, `${roleLabel(message.from)} could not finish`, message.from);
        break;
      default:
        break;
    }
  }
  return out;
}

const QUESTION = /^[*_\s]*QUESTION:[*_\s]*(.*?)[*_\s]*$/i;
const CHOICE = /^\s*(?:[-*+]|\d+[.)])\s+(.*\S)\s*$/;

/** One choice under a question: what the person picks, and what picking it means, when the lead said. */
export type Choice = {label: string; detail: string};

/** `SQLite (recommended): one file, nothing to install`, with the label in bold or not and a dash for the colon. */
function choiceOf(text: string): Choice {
  // What follows a colon is written small; under its label it stands alone, so it starts as a sentence does.
  const detail = (words: string) => words.trim().replace(/^\p{Ll}/u, letter => letter.toUpperCase());
  const bold = /^\*\*(.+?)\*\*\s*(?:[:\u2014\u2013-]\s*)?(.*)$/.exec(text);
  if (bold) return {label: bold[1].replace(/:$/, '').trim(), detail: detail(bold[2])};
  const split = /^(.+?)(?::\s+|\s+[\u2014\u2013-]\s+)(.+)$/.exec(text);
  return split ? {label: split[1].trim(), detail: detail(split[2])} : {label: text, detail: ''};
}

/**
 * A question the lead ends its answer with, as it is told to: a line that starts with `QUESTION:` and the
 * choices under it as a list. `before` is what the answer says above the question: why it is asked. Null for an
 * answer that ends any other way, which is drawn as it was written.
 */
export function question(body: string): {before: string; ask: string; choices: Choice[]} | null {
  const lines = body.replace(/\r\n?/g, '\n').split('\n');
  let at = lines.length - 1;
  while (at >= 0 && !QUESTION.test(lines[at])) at--;
  if (at < 0) return null;
  const ask = QUESTION.exec(lines[at])![1];
  const choices: Choice[] = [];
  for (const line of lines.slice(at + 1)) {
    if (!line.trim()) continue;
    const choice = CHOICE.exec(line);
    if (!choice) return null;
    choices.push(choiceOf(choice[1]));
  }
  if (!ask || choices.length < 2) return null;
  return {before: lines.slice(0, at).join('\n').trim(), ask, choices};
}

const RECOMMENDED = /\s*\((?:recommended|default)\)\s*$/i;

/** A choice as the person sends it: without the note that it is the recommended one. */
export function chosen(label: string): string {
  return label.replace(RECOMMENDED, '').trim();
}

/** Whether the lead marked a choice as the one it recommends. */
export function recommended(label: string): boolean {
  return RECOMMENDED.test(label);
}

const who = (handle: string) => (handle === 'user' ? 'You' : roleLabel(handle));

/** The gray line over a message in a thread, saying what it is. In the thread of `reader`, a report it was given
 * says who wrote it, and a review it wrote says whose work it is of. */
export function caption(message: Message, reader?: string): {text: string; tone: 'plain' | 'pass' | 'fail' | 'error'} {
  const others = (handles: string[]) => handles.map(who).join(', ');
  switch (message.kind) {
    case 'task': return {text: `Task from ${who(message.from)}`, tone: 'plain'};
    case 'report':
      if (message.to.includes('lead') && WORKER_QUESTION.test(message.body)) {
        return {text: reader && message.to.includes(reader) ? `Question from ${who(message.from)}` : `Question for ${others(message.to)}`, tone: 'plain'};
      }
      return {text: reader && message.to.includes(reader) ? `Report from ${who(message.from)}` : `Report to ${others(message.to)}`, tone: 'plain'};
    case 'review': {
      const review = message.from === reader ? `Review of ${others(message.to)}` : 'Review';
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
 * states (such as a standalone `@reviewer` line at the top of a report, or a bare `VERDICT:` line at the end of a review).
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
