// What a team says and does in the demo: one request's run, written out. The demo engine (`engine.ts`) plays it
// beat by beat, the way the engine's turns arrive from the CLIs, so the interface draws it as it draws a real one.

import type {Author, MessageImage, ProviderId, StepAct} from '../../../../packages/app/src/protocol';

/** One thing an agent does in a turn, as a CLI says it: a tool it used, what a command printed, or words on the way.
 * `call` names a tool call that started a sub-agent of the CLI's own or a command left in the background; `within`,
 * the call a step of that sub-agent or what that command printed is under; `act`, what kind of thing a tool did, where its words do not say; `images`, the pictures a tool looked at,
 * each a `data:` URL as its path. */
export type Did = {kind: 'tool' | 'output' | 'text'; body: string; detail?: string; call?: string; within?: string; act?: StepAct; images?: MessageImage[]};

/** A subagent a DM's agent hands work to while it works, through Umbratic: who it is, what it is asked, what it does
 * and what it reports. */
export type Helper = {author: Author; task: string; does: Did[]; says: string};

/** One turn of an agent: what it does, then what it writes. */
/** `shows` is the pictures its words show, each by the address they write. */
export type Turn = {does: Did[]; says: string; shows?: MessageImage[]};

/** What a task changed, as the unified diff of its commit. With `blocked`, git would not apply it: why. */
export type Changes = {diff: string; blocked?: string};

/** A review: the reviewer's turn and whether the work passed. */
export type Review = Turn & {pass: boolean};

/**
 * Everything one request sets off. Without `tasks` the lead's first turn is the answer. With them, the lead answers at
 * once and starts a task for each: a worker takes its turns in the task's thread (a second one when its first is sent
 * back), the reviewer checks each report there, and once every task is done the lead answers with `answer`. A task in
 * `waits` ends its worker's turn with a question for the person, and waits for their reply in the thread.
 */
export type Script = {
  lead: Turn;
  tasks?: Record<string, string>;
  /** Each task's title, as its row in the chat names it. */
  titles?: Record<string, string>;
  workers?: Record<string, Turn[]>;
  reviews?: Record<string, Review[]>;
  waits?: string[];
  /** How much slower than usual a worker takes its steps, by task. */
  slow?: Record<string, number>;
  /** What each task changed, landed as it is done. */
  changes?: Record<string, Changes>;
  /** A task whose work moved to another CLI at a usage limit partway through its first turn: from which, to which. */
  moves?: Record<string, {from: ProviderId; to: ProviderId}>;
  /** A task that stops at a usage limit after its first turn's steps, and goes on this many minutes from now. */
  pauses?: Record<string, number>;
  answer?: Turn;
  /** Subagents the agent hands work to before it answers, in a run without tasks. */
  helpers?: Helper[];
};

export const tool = (body: string, detail?: string): Did => ({kind: 'tool', body, detail});
export const output = (body: string): Did => ({kind: 'output', body});
export const text = (body: string): Did => ({kind: 'text', body});
/** A tool that looked at a picture, given as a `data:` URL. */
export const looked = (did: Did, uri: string): Did => ({...did, images: [{path: uri, mediaType: uri.slice(5, uri.indexOf(';'))}]});
/** What a sub-agent of the CLI's own did, under the call that started it. */
export const under = (call: string, did: Did): Did => ({...did, within: call});
/** The call that starts a sub-agent of the CLI's own, named by its description, with what it is asked. */
export const subAgent = (call: string, description: string, prompt: string): Did => ({kind: 'tool', body: description, detail: prompt, call, act: 'agent'});
/** The last step under a sub-agent's call: it has ended. */
export const ended = (call: string): Did => ({kind: 'tool', body: 'Sub-agent finished', within: call, act: 'agentDone'});
/** The call that starts a command left running in the background, named by its description, with the command. */
export const background = (call: string, description: string, command: string): Did => ({kind: 'tool', body: description, detail: command, call, act: 'run'});
/** The last step under a background command's call: it has finished. */
export const finished = (call: string): Did => ({kind: 'tool', body: 'Command finished', within: call, act: 'agentDone'});

/** One step the demo engine takes, `at` milliseconds into the run. `task` is the key of the task it is in, if any. */
export type Beat =
  | {at: number; type: 'busy'; handle: string; note: string; task?: string}
  | {at: number; type: 'idle'; handle: string; task?: string}
  | {at: number; type: 'step'; handle: string; did: Did; task?: string}
  | {at: number; type: 'post'; from: string; to: string[]; kind: 'message' | 'report' | 'review' | 'task'; main: boolean; body: string; verdict: 'pass' | 'fail' | null;
    task?: string; author?: Author; images?: MessageImage[]}
  | {at: number; type: 'task'; task: string; handle: string; title: string; body: string}
  | {at: number; type: 'status'; task: string; status: 'done' | 'waiting'; changes?: Changes}
  | {at: number; type: 'moved'; task: string; from: ProviderId; to: ProviderId}
  | {at: number; type: 'paused'; task: string; minutes: number}
  | {at: number; type: 'done'};

/** How long a step takes to show, by kind: long enough to read along, short enough to watch a whole run. */
const PACE = {tool: 850, output: 380, text: 700};

/** What the activity line says while an agent is on a step. */
function note(did: Did): string | null {
  return did.kind === 'tool' ? did.body : did.kind === 'text' ? 'Thinking' : null;
}

/** A turn from `start`: each step and the note beside the agent, then `end` with what it wrote. */
function turn(beats: Beat[], handle: string, start: number, does: Did[], first = 'Thinking', task?: string, slow = 1): number {
  let at = start;
  beats.push({at, type: 'busy', handle, note: first, task});
  for (const did of does) {
    at += PACE[did.kind] * slow;
    beats.push({at, type: 'step', handle, did, task});
    const said = note(did);
    if (said) beats.push({at: at + 1, type: 'busy', handle, note: said, task});
  }
  return at + 600;
}

/** A task's title when the script gives none: the first sentence of what it asks, cut short. */
export function titleOf(body: string): string {
  const sentence = body.replace(/`/g, '').split(/(?<=[.!?])\s|\n/)[0].replace(/[.!?]$/, '').trim();
  return sentence.length > 60 ? `${sentence.slice(0, 57).trimEnd()}…` : sentence;
}

/**
 * The beats of a script for a team with these workers and, when it has one, a reviewer. A script written for more
 * workers than the team has gives the extra tasks to the workers it has, one after another; with no reviewer, a
 * report finishes its task.
 */
export function beats(script: Script, workers: string[], reviewer: boolean): Beat[] {
  const out: Beat[] = [];
  const wanted = Object.keys(script.tasks ?? {});
  const seat = (handle: string) => workers[Math.max(0, wanted.indexOf(handle)) % Math.max(1, workers.length)] ?? 'worker-1';
  const named = (words: string) => words
    .replace(/@worker-(\d)/g, (_, n) => `@${seat(`worker-${n}`)}`)
    .replace(/\bWorker (\d)\b/g, (_, n) => `Worker ${seat(`worker-${n}`).slice(7)}`);

  let at = turn(out, 'lead', 250, script.lead.does);
  (script.helpers ?? []).forEach((helper, index) => {
    const handle = `subagent-${index + 1}`;
    out.push({at, type: 'post', from: 'lead', to: [handle], kind: 'task', main: false, body: helper.task, verdict: null});
    at = turn(out, handle, at + 200, helper.does, 'Reading the task');
    out.push({at, type: 'post', from: handle, to: ['lead'], kind: 'report', main: false, body: helper.says, verdict: null, author: helper.author},
      {at, type: 'idle', handle});
    at += 400;
  });
  if (!wanted.length || !workers.length) {
    out.push({at, type: 'post', from: 'lead', to: ['user'], kind: 'message', main: true, body: named(script.lead.says), verdict: null});
    out.push({at, type: 'idle', handle: 'lead'}, {at, type: 'done'});
    return out;
  }
  // The lead starts its tasks during its turn, and answers the person as it ends: the rows hang under that answer.
  wanted.forEach((key, index) => out.push({at: at - 300 + 40 * index, type: 'task', task: key, handle: seat(key),
    title: script.titles?.[key] ?? titleOf(script.tasks![key]), body: named(script.tasks![key])}));
  out.push({at, type: 'post', from: 'lead', to: ['user'], kind: 'message', main: true, body: named(script.lead.says), verdict: null},
    {at: at + 1, type: 'idle', handle: 'lead'});

  // Each seat takes one turn at a time; the reviewer too. A report waits for the reviewer to be free.
  const free = new Map<string, number>();
  const reports: {key: string; index: number; at: number}[] = [];
  let last = at;
  const work = (key: string, index: number, from: number) => {
    const turnOf = script.workers?.[key]?.[index];
    if (!turnOf) return;
    const who = seat(key);
    const start = Math.max(from, free.get(who) ?? 0);
    const end = turn(out, who, start, turnOf.does.map(did => ({...did, body: named(did.body)})), index ? 'Reading the review' : 'Reading the task',
      key, script.slow?.[key] ?? 1);
    const moved = index ? undefined : script.moves?.[key];
    if (moved) out.push({at: Math.round((start + end) / 2), type: 'moved', task: key, ...moved});
    const paused = index ? undefined : script.pauses?.[key];
    if (paused) {
      out.push({at: end, type: 'idle', handle: who, task: key}, {at: end + 1, type: 'paused', task: key, minutes: paused});
      free.set(who, end + 1);
      last = Math.max(last, end);
      return;
    }
    out.push({at: end, type: 'post', from: who, to: ['lead'], kind: 'report', main: false, body: named(turnOf.says), verdict: null, task: key},
      {at: end, type: 'idle', handle: who, task: key});
    free.set(who, end + 1);
    last = Math.max(last, end);
    if (script.waits?.includes(key)) out.push({at: end + 1, type: 'status', task: key, status: 'waiting'});
    else if (!reviewer) out.push({at: end + 1, type: 'status', task: key, status: 'done', changes: script.changes?.[key]});
    else reports.push({key, index, at: end});
  };
  wanted.forEach((key, index) => work(key, 0, at + 500 + index * 380));

  let reviewerFree = 0;
  while (reports.length) {
    reports.sort((a, b) => a.at - b.at);
    const report = reports.shift()!;
    const review = script.reviews?.[report.key]?.[report.index];
    if (!review) { out.push({at: report.at + 1, type: 'status', task: report.key, status: 'done', changes: script.changes?.[report.key]}); continue; }
    const start = Math.max(reviewerFree, report.at + 300);
    const end = turn(out, 'reviewer', start, review.does.map(did => ({...did, body: named(did.body)})), `Checking ${named(`Worker ${report.key.slice(7)}`)}'s work`, report.key);
    out.push({at: end, type: 'post', from: 'reviewer', to: [seat(report.key)], kind: 'review', main: false, body: named(review.says),
      verdict: review.pass ? 'pass' : 'fail', task: report.key}, {at: end, type: 'idle', handle: 'reviewer', task: report.key});
    reviewerFree = end + 1;
    last = Math.max(last, end);
    if (review.pass) out.push({at: end + 1, type: 'status', task: report.key, status: 'done', changes: script.changes?.[report.key]});
    else work(report.key, report.index + 1, end + 400);
  }

  // A task that waits on the person, or on a usage limit, holds the lead's answer until it is done.
  if (!script.waits?.length && !script.pauses) {
    const answer = script.answer ?? {does: [], says: 'Done.'};
    at = turn(out, 'lead', last + 500, answer.does, 'Reading the results');
    out.push({at, type: 'post', from: 'lead', to: ['user'], kind: 'message', main: true, body: named(answer.says), verdict: null, images: answer.shows},
      {at, type: 'idle', handle: 'lead'});
    last = at;
  }
  out.push({at: last + 2, type: 'done'});
  return out.sort((a, b) => a.at - b.at);
}

/** What a worker does when the person replies in its thread: reads the reply, finishes, and the reviewer passes it. */
export function followUp(handle: string, reply: string, reviewer: boolean): Beat[] {
  const out: Beat[] = [];
  const task = 'reply';
  const quoted = reply.length > 60 ? `${reply.slice(0, 57).trimEnd()}…` : reply;
  let at = turn(out, handle, 300, [tool('Reading the reply'), tool('Editing the change'), tool('Running npm test', 'npm test'), output('      Tests  54 passed (54)')],
    'Reading your reply', task);
  out.push({at, type: 'post', from: handle, to: ['lead'], kind: 'report', main: false, verdict: null, task,
    body: `Done as you said (“${quoted}”). All 54 tests pass.`}, {at, type: 'idle', handle, task});
  if (reviewer) {
    at = turn(out, 'reviewer', at + 300, [tool('Reading the change')], 'Checking the work', task);
    out.push({at, type: 'post', from: 'reviewer', to: [handle], kind: 'review', main: false, verdict: 'pass', task,
      body: 'Follows the reply, and the tests pass.\n\nVERDICT: PASS'}, {at, type: 'idle', handle: 'reviewer', task});
  }
  out.push({at: at + 1, type: 'status', task, status: 'done'});
  return out;
}
