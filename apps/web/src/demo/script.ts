// What a team says and does in the demo: one request's run, written out. The demo engine (`engine.ts`) plays it
// beat by beat, the way the engine's turns arrive from the CLIs, so the interface draws it as it draws a real one.

/** One thing an agent does in a turn, as a CLI says it: a tool it used, what a command printed, or words on the way. */
export type Did = {kind: 'tool' | 'output' | 'text'; body: string; detail?: string};

/** One turn of an agent: what it does, then what it writes. */
export type Turn = {does: Did[]; says: string};

/** A review: the reviewer's turn and whether the work passed. */
export type Review = Turn & {pass: boolean};

/**
 * Everything one request sets off. Without `tasks` the lead's first turn is the answer. With them, what the lead says
 * first is shown to the person at once, each worker takes its turns (a second one when its first is sent back), the
 * reviewer checks each of them, and the lead answers with `answer`.
 */
export type Script = {
  lead: Turn;
  tasks?: Record<string, string>;
  workers?: Record<string, Turn[]>;
  reviews?: Record<string, Review[]>;
  answer?: Turn;
};

export const tool = (body: string, detail?: string): Did => ({kind: 'tool', body, detail});
export const output = (body: string): Did => ({kind: 'output', body});
export const text = (body: string): Did => ({kind: 'text', body});

/** One step the demo engine takes, `at` milliseconds into the run. */
export type Beat =
  | {at: number; type: 'busy'; handle: string; note: string}
  | {at: number; type: 'idle'; handle: string}
  | {at: number; type: 'step'; handle: string; did: Did}
  | {at: number; type: 'post'; from: string; to: string[]; kind: 'message' | 'task' | 'report' | 'review'; main: boolean; body: string; verdict: 'pass' | 'fail' | null}
  | {at: number; type: 'done'};

/** How long a step takes to show, by kind: long enough to read along, short enough to watch a whole run. */
const PACE = {tool: 850, output: 380, text: 700};

/** What the activity line says while an agent is on a step. */
function note(did: Did): string | null {
  return did.kind === 'tool' ? did.body : did.kind === 'text' ? 'Thinking' : null;
}

/** A turn from `start`: each step and the note beside the agent, then `end` with what it wrote. */
function turn(beats: Beat[], handle: string, start: number, does: Did[], first = 'Thinking'): number {
  let at = start;
  beats.push({at, type: 'busy', handle, note: first});
  for (const did of does) {
    at += PACE[did.kind];
    beats.push({at, type: 'step', handle, did});
    const said = note(did);
    if (said) beats.push({at: at + 1, type: 'busy', handle, note: said});
  }
  return at + 600;
}

/**
 * The beats of a script for a team with these workers and, when it has one, a reviewer. A script written for more
 * workers than the team has gives the extra tasks to the workers it has, one after another; with no reviewer, each
 * report goes to the lead.
 */
export function beats(script: Script, workers: string[], reviewer: boolean): Beat[] {
  const out: Beat[] = [];
  const wanted = Object.keys(script.tasks ?? {});
  const seat = (handle: string) => workers[Math.max(0, wanted.indexOf(handle)) % Math.max(1, workers.length)] ?? 'worker-1';
  const named = (words: string) => words
    .replace(/@worker-(\d)/g, (_, n) => `@${seat(`worker-${n}`)}`)
    .replace(/\bWorker (\d)\b/g, (_, n) => `Worker ${seat(`worker-${n}`).slice(7)}`);

  let at = turn(out, 'lead', 250, script.lead.does);
  out.push({at, type: 'post', from: 'lead', to: ['user'], kind: 'message', main: true, body: named(script.lead.says), verdict: null});
  if (!wanted.length || !workers.length) {
    out.push({at, type: 'idle', handle: 'lead'}, {at, type: 'done'});
    return out;
  }
  wanted.forEach((handle, index) => out.push({at: at + 40 * (index + 1), type: 'post', from: 'lead', to: [seat(handle)], kind: 'task', main: false,
    body: named(script.tasks![handle]), verdict: null}));
  out.push({at: at + 60, type: 'idle', handle: 'lead'});

  // Each seat takes one turn at a time; the reviewer too. A report waits for the reviewer to be free.
  const free = new Map<string, number>();
  const reports: {handle: string; index: number; at: number}[] = [];
  const work = (handle: string, index: number, from: number) => {
    const turnOf = script.workers?.[handle]?.[index];
    if (!turnOf) return;
    const who = seat(handle);
    const start = Math.max(from, free.get(who) ?? 0);
    const end = turn(out, who, start, turnOf.does.map(did => ({...did, body: named(did.body)})), index ? 'Reading the review' : 'Reading the task');
    out.push({at: end, type: 'post', from: who, to: [reviewer ? 'reviewer' : 'lead'], kind: 'report', main: false, body: named(turnOf.says), verdict: null},
      {at: end, type: 'idle', handle: who});
    free.set(who, end + 1);
    reports.push({handle, index, at: end});
  };
  wanted.forEach((handle, index) => work(handle, 0, at + 500 + index * 380));

  let last = Math.max(...reports.map(report => report.at));
  if (reviewer) {
    let reviewerFree = 0;
    while (reports.length) {
      reports.sort((a, b) => a.at - b.at);
      const report = reports.shift()!;
      const review = script.reviews?.[report.handle]?.[report.index];
      if (!review) continue;
      const start = Math.max(reviewerFree, report.at + 300);
      const end = turn(out, 'reviewer', start, review.does.map(did => ({...did, body: named(did.body)})), `Checking ${named(`Worker ${report.handle.slice(7)}`)}'s work`);
      out.push({at: end, type: 'post', from: 'reviewer', to: [seat(report.handle)], kind: 'review', main: false, body: named(review.says),
        verdict: review.pass ? 'pass' : 'fail'}, {at: end, type: 'idle', handle: 'reviewer'});
      reviewerFree = end + 1;
      last = Math.max(last, end);
      if (!review.pass) work(report.handle, report.index + 1, end + 400);
    }
  }

  const answer = script.answer ?? {does: [], says: 'Done.'};
  at = turn(out, 'lead', last + 500, answer.does, 'Reading the results');
  out.push({at, type: 'post', from: 'lead', to: ['user'], kind: 'message', main: true, body: named(answer.says), verdict: null},
    {at, type: 'idle', handle: 'lead'}, {at, type: 'done'});
  return out.sort((a, b) => a.at - b.at);
}
