import type {Agent, Message, MessageImage, Provider, Step} from './protocol';
import {namesFile} from './syntax';
import {SUBAGENT, agentModelName, authorModelName, roleLabel} from './team';

/** Everything one request set off, in the order it was written. */
export type Run = {id: string; messages: Message[]};

const grouped = new WeakMap<Message[], Run[]>();

/** The channel's messages grouped by run, runs in the order they started: the same runs for the same list. */
export function groupRuns(messages: Message[]): Run[] {
  let runs = grouped.get(messages);
  if (!runs) grouped.set(messages, runs = group(messages));
  return runs;
}

function group(messages: Message[]): Run[] {
  const len = messages.length;
  if (!len) return [];
  let sorted = true;
  for (let i = 1; i < len; i++) {
    if (messages[i].seq < messages[i - 1].seq) { sorted = false; break; }
  }
  const ordered = sorted ? messages : [...messages].sort((a, b) => a.seq - b.seq);
  const runs = new Map<string, Run>();
  const out: Run[] = [];
  let lastRun: Run | null = null;
  for (let i = 0; i < len; i++) {
    const message = ordered[i];
    const runId = message.runId;
    let run: Run | undefined = lastRun && lastRun.id === runId ? lastRun : runs.get(runId);
    if (!run) { run = {id: runId, messages: []}; runs.set(runId, run); out.push(run); }
    run.messages.push(message);
    lastRun = run;
  }
  return out;
}

/**
 * Where another model starts in a DM. `runs` names the model that starts with a run, by the run's id: the
 * run's first reply is by another model than the reply before it. A run still without a reply, the newest, is the
 * agent's as it is now. `next` names the model the agent was put on since the last reply, before anything is written.
 */
export function modelStarts(runs: Run[], lead: Agent | undefined, providers: Provider[]): {runs: Record<string, string>; next: string | null} {
  const out: Record<string, string> = {};
  const now = lead ? agentModelName(lead, providers) : null;
  let last: string | null = null;
  for (let index = 0; index < runs.length; index++) {
    const author = runs[index].messages.find(message => message.main && message.from === 'lead' && message.author)?.author;
    const name = author ? authorModelName(author, 'lead', [], providers) : index === runs.length - 1 ? now : null;
    if (!name) continue;
    if (last !== null && name !== last) out[runs[index].id] = name;
    last = name;
  }
  return {runs: out, next: last !== null && now !== null && now !== last ? now : null};
}

/** Whether it is one of the team the lead hands work to. */
const led = (handle: string) => handle !== 'lead' && handle !== 'user';

/** The sub-agents a run's delegation went through, in the order they first appear. */
export function subAgents(run: Run): string[] {
  const out: string[] = [];
  const messages = run.messages;
  for (let i = 0; i < messages.length; i++) {
    const message = messages[i];
    if (message.main) continue;
    if (led(message.from) && !out.includes(message.from)) out.push(message.from);
    const to = message.to;
    for (let j = 0; j < to.length; j++) {
      const handle = to[j];
      if (led(handle) && !out.includes(handle)) out.push(handle);
    }
  }
  return out;
}

/** One sub-agent's thread in a run: what it was handed, what it said, what was said back to it, and what the person
 * wrote to it in the chat. */
export function thread(run: Run, handle: string): Message[] {
  const out: Message[] = [];
  const messages = run.messages;
  for (let i = 0; i < messages.length; i++) {
    const message = messages[i];
    if (message.main) {
      if (message.from === 'user' && led(handle) && message.to[0] === handle) out.push(message);
      continue;
    }
    if (message.from === handle || (message.to.length === 1 ? message.to[0] === handle : message.to.includes(handle))) {
      out.push(message);
    }
  }
  return out;
}

/** The reviewer's verdict on the run: passed when the last review of every reviewed worker passed. Null without reviews. */
export function review(run: Run): {passed: boolean; by: string} | null {
  const last = new Map<string, Message>();
  let newest: Message | null = null;
  for (const item of run.messages) {
    if (item.kind !== 'review') continue;
    last.set(item.to[0] ?? '', item);
    newest = item;
  }
  if (!newest) return null;
  let passed = true;
  for (const item of last.values()) {
    if (item.verdict !== 'pass') { passed = false; break; }
  }
  return {passed, by: newest.author?.name ?? 'Reviewer'};
}

/** "Worker 1", "Worker 1 and Worker 2", "Worker 1, Worker 2 and Worker 3". */
export function names(handles: string[]): string {
  const len = handles.length;
  if (len === 0) return '';
  if (len === 1) return roleLabel(handles[0]);
  if (len === 2) return `${roleLabel(handles[0])} and ${roleLabel(handles[1])}`;
  const labels = handles.map(roleLabel);
  return `${labels.slice(0, -1).join(', ')} and ${labels[len - 1]}`;
}

const WORKER_QUESTION = /^(?:[*_`#>\s]*)(?:@lead(?:[*_`#>:,—–\-\s]+))?QUESTION[*_` ]*:/i;

const QUESTION = /^[*_`#>\s]*QUESTION[*_`#>\s]*:[*_`\s]*(.*?)[*_`\s]*$/i;
/** A line that asks: one that ends in a question mark, in bold or not, with or without a note in brackets after it. A
 * heading is a title, and asks nothing. */
const ASKS = /^(?!\s*#)[*_`>\s]*(.*[?\uff1f])[*_`\s]*(\([^()]*\))?[*_`\s]*$/;
const CHOICE = /^ ?(?:[-*+]|\d+[.)])[ \t]+(.*\S)\s*$/;
/** A line set in under a list item: more of that item. */
const SET_IN = /^(?: {2}|\t)/;

/** One choice under a question: what the person picks, and what picking it means, when the lead said. */
export type Choice = {label: string; detail: string};

/** One question and its choices, as parsed from the end of an agent's answer. */
export type ParsedQuestion = {ask: string; choices: Choice[]};

/** One or more consecutive questions at the end of an agent's answer, with any prose before the first one. */
export type ParsedQuestions = {before: string; questions: ParsedQuestion[]};

const LEADING_INDEX = /^\[\d+\]\s*/;
const RECOMMENDED_START = /^\((?:recommended|default)\)\s+/i;
const RECOMMENDED_END = /\s*\((?:recommended|default)\)\s*$/i;

/**
 * `SQLite (recommended): one file, nothing to install`, with the label in bold or not and a dash for the colon.
 * Strips leading `[1] ` index tags emitted by some CLIs.
 * `more` is what the agent set in under the item: the rest of what choosing it means.
 */
function choiceOf(raw: string, more: string): Choice {
  const text = raw.replace(LEADING_INDEX, '').trim();
  // What follows a colon is written small; under its label it stands alone, so it starts as a sentence does.
  const detail = (...words: string[]) => words.map(word => word.trim()).filter(Boolean).join(' ').replace(/^\p{Ll}/u, letter => letter.toUpperCase());
  const bold = /^\*\*(.+?)\*\*\s*(?:[:\u2014\u2013-]\s*)?(.*)$/.exec(text);
  if (bold) return {label: bold[1].replace(/:$/, '').trim(), detail: detail(bold[2], more)};
  const split = /^(.+?)(?::\s+|\s+[\u2014\u2013-]\s+)(.+)$/.exec(text);
  return split ? {label: split[1].trim(), detail: detail(split[2], more)} : {label: text, detail: detail(more)};
}

/** Parses one trailing `(askLine, choices[])` block ending at `limit`, returning the block and where to scan before it. */
function trailingQuestion(body: string, limit: number): {item: ParsedQuestion; nextEnd: number} | null {
  const choices: Choice[] = [];
  let more: string[] = [];
  let end = limit;
  let askLine: string | null = null;
  let askStart = -1;
  while (end > 0) {
    const nl = body.lastIndexOf('\n', end - 1);
    const start = nl + 1;
    let lineEnd = end;
    if (lineEnd > start && body.charCodeAt(lineEnd - 1) === 13) lineEnd--;
    const line = body.slice(start, lineEnd);
    end = nl;
    if (!line.trim()) {
      if (nl < 0) break;
      continue;
    }
    if (SET_IN.test(line)) {
      more.unshift(line.trim());
      if (nl < 0) break;
      continue;
    }
    const choice = CHOICE.exec(line);
    if (!choice) {
      askLine = line;
      askStart = start;
      break;
    }
    choices.unshift(choiceOf(choice[1], more.join(' ')));
    more = [];
    if (nl < 0) break;
  }
  if (askLine === null || choices.length < 2 || more.length) return null;
  const asks = QUESTION.exec(askLine) ?? ASKS.exec(askLine);
  const ask = asks?.slice(1).filter(Boolean).join(' ');
  if (!ask) return null;
  let nextEnd = askStart;
  if (nextEnd > 0 && body.charCodeAt(nextEnd - 1) === 10) nextEnd--;
  if (nextEnd > 0 && body.charCodeAt(nextEnd - 1) === 13) nextEnd--;
  return {item: {ask, choices}, nextEnd};
}

/**
 * One or more consecutive questions an agent ends its answer with, each a line ending in `?` (or starting with
 * `QUESTION:`) followed by two or more list choices, with nothing after the last list. `before` is any prose above the
 * first question.
 */
export function questionsOf(body: string): ParsedQuestions | null {
  const len = body.length;
  if (len < 10) return null;
  const questions: ParsedQuestion[] = [];
  let cursor = len;
  while (cursor > 0) {
    const found = trailingQuestion(body, cursor);
    if (!found) break;
    questions.unshift(found.item);
    cursor = found.nextEnd;
  }
  if (!questions.length) return null;
  const rawBefore = cursor > 0 ? body.slice(0, cursor) : '';
  const before = (rawBefore.indexOf('\r') >= 0 ? rawBefore.replace(/\r\n?/g, '\n') : rawBefore).trim();
  return {before, questions};
}

/**
 * A question an agent ends its answer with, read as it wrote it: a line that ends in a question mark, or that starts
 * with `QUESTION:`, and two choices or more under it as a list, with nothing after them. `before` is what the answer
 * says above the question: why it is asked. Null for an answer that ends any other way, which is drawn as it was
 * written. The engine reads the same, for the channel's yellow dot.
 */
export function question(body: string): {before: string; ask: string; choices: Choice[]} | null {
  const found = trailingQuestion(body, body.length);
  if (!found) return null;
  const rawBefore = found.nextEnd > 0 ? body.slice(0, found.nextEnd) : '';
  const before = (rawBefore.indexOf('\r') >= 0 ? rawBefore.replace(/\r\n?/g, '\n') : rawBefore).trim();
  return {before, ask: found.item.ask, choices: found.item.choices};
}

/** A choice as the person sends it: without any leading `[1]` index or `(Recommended)` / `(Default)` tag. */
export function chosen(label: string): string {
  return label
    .replace(LEADING_INDEX, '')
    .replace(RECOMMENDED_START, '')
    .replace(RECOMMENDED_END, '')
    .trim();
}

/** Whether the lead marked a choice as the one it recommends. */
export function recommended(label: string): boolean {
  const stripped = label.replace(LEADING_INDEX, '').trim();
  return RECOMMENDED_START.test(stripped) || RECOMMENDED_END.test(stripped);
}

/** Formats answers submitted from an inline question card into a clean reply for the agent. */
export function formatQuestionAnswers(questions: ParsedQuestion[], answers: Record<number, string>): string {
  if (questions.length === 1) return (answers[0] ?? '').trim();
  return questions
    .map((q, index) => `${index + 1}. ${q.ask}\n${(answers[index] ?? '').trim()}`)
    .filter(Boolean)
    .join('\n\n');
}

/**
 * Matches a user reply back to the questions in an inline card. `fromCard` is true when the reply matches a clicked
 * option or our structured multi-question card submission, so the UI can show the answered card cleanly without
 * duplicating the clicked text as a separate chat bubble.
 */
export function matchQuestionAnswers(reply: string, questions: ParsedQuestion[]): {answers: Record<number, string>; fromCard: boolean} {
  const trimmed = reply.trim();
  if (!trimmed) return {answers: {}, fromCard: false};
  if (questions.length === 1) {
    const cleanReply = chosen(trimmed);
    const matched = questions[0].choices.find(c => chosen(c.label) === cleanReply || c.label.trim() === trimmed);
    if (matched) return {answers: {0: chosen(matched.label)}, fromCard: true};
    return {answers: {0: trimmed}, fromCard: false};
  }
  const answers: Record<number, string> = {};
  const blocks = trimmed.split(/\n{2,}/);
  let structured = 0;
  for (const block of blocks) {
    const firstNl = block.indexOf('\n');
    if (firstNl < 0) continue;
    const head = block.slice(0, firstNl).trim();
    const val = block.slice(firstNl + 1).trim();
    const numbered = /^(\d+)\.\s*(.+)$/.exec(head);
    if (!numbered || !val) continue;
    const idx = Number(numbered[1]) - 1;
    if (idx >= 0 && idx < questions.length) {
      answers[idx] = val;
      structured++;
    }
  }
  if (structured > 0 && structured === blocks.length) return {answers, fromCard: true};
  // Legacy single-line reply (e.g. clicking only the last question before multi-question support): match against any question.
  const cleanReply = chosen(trimmed);
  for (let i = questions.length - 1; i >= 0; i--) {
    const matched = questions[i].choices.find(c => chosen(c.label) === cleanReply || c.label.trim() === trimmed);
    if (matched) return {answers: {[i]: chosen(matched.label)}, fromCard: true};
  }
  return {answers: {[questions.length - 1]: trimmed}, fromCard: false};
}

const who = (handle: string) => (handle === 'user' ? 'You' : roleLabel(handle));

/** The gray line over a message in a thread, saying what it is. In the thread of `reader`, a report it was given
 * says who wrote it, and a review it wrote says whose work it is of. */
export function caption(message: Message, reader?: string): {text: string; tone: 'plain' | 'pass' | 'fail' | 'error'} {
  const others = (handles: string[]) => (handles.length === 1 ? who(handles[0]) : handles.map(who).join(', '));
  switch (message.kind) {
    case 'task': return {text: `Task from ${who(message.from)}`, tone: 'plain'};
    case 'report':
      if (message.to.includes('lead') && WORKER_QUESTION.test(message.body)) {
        return {text: reader && message.to.includes(reader) ? `Question from ${who(message.from)}` : `Question for ${others(message.to)}`, tone: 'plain'};
      }
      return {text: reader && message.to.includes(reader) ? `Report from ${who(message.from)}` : `Report to ${others(message.to)}`, tone: 'plain'};
    case 'review': {
      const review = message.from === reader
        ? (message.to.includes('lead') ? 'Completion review' : `Review of ${others(message.to)}`)
        : 'Review';
      return message.verdict === 'pass' ? {text: `${review} · Passed`, tone: 'pass'} : {text: `${review} · Sent back`, tone: 'fail'};
    }
    case 'error': return {text: 'Error', tone: 'error'};
    default: return {text: `${who(message.from)} to ${others(message.to)}`, tone: 'plain'};
  }
}

/** Who the quiet line that keeps the person's answers to an agent's questions in the chat is from. */
export const ANSWERS = 'answers';

/** The person's answers to an agent's questions, as the chat keeps them once sent: each question with what they chose
 * or wrote for it. Null for any other message. */
export function answeredOf(message: Message): {question: string; answer: string}[] | null {
  if (message.from !== ANSWERS) return null;
  try {
    const kept = JSON.parse(message.body) as {questions?: {question?: unknown; answer?: unknown}[]};
    return (kept.questions ?? []).map(item => ({question: String(item.question ?? ''), answer: String(item.answer ?? '')}));
  } catch {
    return [];
  }
}

const PEER_FROM = /^\[From (.+?)\]: ?/;

/** A message another chat's agent sent this one, as the chat shows it: the chat it came from, by name and by its id
 * after the lead's handle when the message has it, and what it said. Null for any other message. */
export function peerOf(message: Message): {name: string; chatId: string | null; body: string} | null {
  if (message.from !== 'peer') return null;
  const said = PEER_FROM.exec(message.body);
  return {name: said ? said[1] : 'another chat', chatId: message.to[1] ?? null, body: said ? message.body.slice(said[0].length) : message.body};
}

const VERDICT_PREFIX = /^VERDICT/i;
const VERDICT_BARE = /^VERDICT[:*` ]*(PASS|FAIL)[.!]?$/i;
const TRIM_VERDICT = /^[*`_# ]+|[*`_# ]+$/g;

/** A review as the threads show it: without its `VERDICT:` line, the last one, which the line over it already says.
 * A verdict line that says more than the verdict stays. */
export function reviewBody(body: string): string {
  // Scan backwards line by line without splitting the full body into an array.
  let end = body.length;
  while (end > 0) {
    const nl = body.lastIndexOf('\n', end - 1);
    const start = nl + 1;
    // Quick skip: a verdict line starts (after optional whitespace/*`_#) with 'V' or 'v'.
    let p = start;
    while (p < end) {
      const ch = body.charCodeAt(p);
      if (ch === 32 || ch === 9 || ch === 13 || ch === 42 || ch === 96 || ch === 95 || ch === 35) p++;
      else break;
    }
    if (p < end && (body.charCodeAt(p) === 86 || body.charCodeAt(p) === 118)) {
      const bare = body.slice(start, end).trim().replace(TRIM_VERDICT, '');
      if (VERDICT_PREFIX.test(bare)) {
        if (VERDICT_BARE.test(bare)) {
          const before = nl >= 0 ? body.slice(0, nl) : '';
          const after = end < body.length ? body.slice(end + 1) : '';
          return (before && after ? `${before}\n${after}` : before || after).trim();
        }
        break;
      }
    }
    if (nl < 0) break;
    end = nl;
  }
  return body.trim();
}

/**
 * The message body as a sub-agent thread card shows it: strips redundant routing lines that the card header already
 * states (such as a standalone `@reviewer` line at the top of a report, or a bare `VERDICT:` line at the end of a review).
 */
export function threadBody(message: Message): string {
  if (message.kind === 'review') return reviewBody(message.body);
  if (message.kind !== 'report' && message.kind !== 'task') return message.body;
  if (!message.to.length) return message.body;
  const trimmed = message.body.trim();
  if (!trimmed) return '';
  if (trimmed.indexOf('@') !== 0 && trimmed[0] !== '*' && trimmed[0] !== '`' && trimmed[0] !== '_') return trimmed;
  const normalized = trimmed.indexOf('\r') >= 0 ? trimmed.replace(/\r\n?/g, '\n') : trimmed;
  const firstNl = normalized.indexOf('\n');
  const firstLine = firstNl >= 0 ? normalized.slice(0, firstNl).trim() : normalized;
  const hasTarget = (name: string) => {
    const lower = name.toLowerCase();
    for (let i = 0; i < message.to.length; i++) if (message.to[i].toLowerCase() === lower) return true;
    return false;
  };
  const leadLine = firstLine.replace(/^[*`_]+|[*`_]+$/g, '');
  const solo = /^@([A-Za-z][\w-]*)[:.,]?$/.exec(leadLine);
  if (solo && hasTarget(solo[1])) {
    return firstNl >= 0 ? normalized.slice(firstNl + 1).trim() : '';
  }
  const inlineLead = /^@([A-Za-z][\w-]*)[:,]?\s+(.*)$/.exec(firstLine);
  if (inlineLead && hasTarget(inlineLead[1])) {
    return firstNl >= 0 ? `${inlineLead[2]}\n${normalized.slice(firstNl + 1)}`.trim() : inlineLead[2].trim();
  }
  return trimmed;
}

const WHOLE_LINES = 24;
const WHOLE_CHARS = 2000;
const FIRST_LINES = 12;
const FIRST_CHARS = 1200;

/**
 * The first lines of a long message, as an agent's log shows it until it is opened: null for one short enough to
 * show whole. A report can run to thousands of words, and a log draws every message in it when it opens.
 */
export function firstLines(body: string): string | null {
  let newlines = 0;
  let cutPos = body.length;
  let pos = 0;
  const checkLines = body.length <= WHOLE_CHARS ? WHOLE_LINES : FIRST_LINES;
  while (newlines < checkLines) {
    const nl = body.indexOf('\n', pos);
    if (nl < 0) break;
    newlines++;
    if (newlines === FIRST_LINES) cutPos = nl;
    pos = nl + 1;
  }
  if (body.length <= WHOLE_CHARS && newlines < WHOLE_LINES) return null;
  let cut = body.slice(0, cutPos);
  if (cut.length > FIRST_CHARS) {
    const line = cut.lastIndexOf('\n', FIRST_CHARS);
    const word = cut.lastIndexOf(' ', FIRST_CHARS);
    cut = cut.slice(0, line > 0 ? line : word > 0 ? word : FIRST_CHARS);
  }
  return `${cut.trimEnd()}\n\n…`;
}

/** A part of an agent's log: a message of its thread, what it did between two of them, or a sub-agent it handed
 * work to, with the first line of what it asked, which opens that sub-agent's log. `key` is the same for as long as
 * the work is in the log. */
export type LogItem =
  | {type: 'message'; message: Message}
  | {type: 'work'; key: string; steps: Step[]}
  | {type: 'agent'; handle: string; asked: string};

/** The first line of what a message says that has words in it. */
function opening(body: string): string {
  let start = 0;
  const len = body.length;
  while (start <= len) {
    const nl = body.indexOf('\n', start);
    const end = nl < 0 ? len : nl;
    const words = body.slice(start, end).replace(/^[\s#>*_`-]+|[\s*_`]+$/g, '');
    if (words) return words;
    if (nl < 0) break;
    start = nl + 1;
  }
  return '';
}

/** The lead's whole log in a run: its tool steps and the messages to and from it in order, with a row for each
 * subagent where it first handed it work. It leaves out what the person wrote and what the lead wrote them, which the
 * chat shows, and tasks and reviewer handoffs, which are in those agents' own logs. */
export function leadLog(run: Run, steps: Step[]): LogItem[] {
  const did: Step[] = [];
  let sorted = true;
  let prevId = -Infinity;
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i];
    if (step.runId !== run.id || step.handle !== 'lead') continue;
    if (step.id < prevId) sorted = false;
    prevId = step.id;
    did.push(step);
  }
  if (!sorted) did.sort((a, b) => a.id - b.id);
  const items: LogItem[] = [];
  const handed = new Set<string>();
  let next = 0;
  let last = 'start';
  const work = (before: number) => {
    const from = next;
    while (next < did.length && did[next].after < before) next++;
    if (next > from) items.push({type: 'work', key: `after-${last}`, steps: did.slice(from, next)});
  };
  for (const message of run.messages) {
    if (message.from === 'user' || message.from === ANSWERS || message.kind === 'skill' || message.kind === 'scheduled') continue;
    if (message.from === 'lead' && !message.main && (message.kind === 'task' || message.to.includes('reviewer'))) {
      const handle = message.kind === 'task' && message.to.length === 1 ? message.to[0] : null;
      if (!handle || !SUBAGENT.test(handle) || handed.has(handle)) continue;
      handed.add(handle);
      work(message.seq);
      items.push({type: 'agent', handle, asked: opening(threadBody(message))});
      last = message.id;
      continue;
    }
    if (message.from !== 'lead' && !message.to.includes('lead')) continue;
    work(message.seq);
    if (!(message.from === 'lead' && message.main)) items.push({type: 'message', message});
    last = message.id;
  }
  work(Infinity);
  return items;
}

/** One sub-agent's whole log in a run: its thread, with what it did in each turn where it did it. */
export function agentLog(run: Run, handle: string, steps: Step[]): LogItem[] {
  const did: Step[] = [];
  let sorted = true;
  let prevId = -Infinity;
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i];
    if (step.runId !== run.id || step.handle !== handle) continue;
    if (step.id < prevId) sorted = false;
    prevId = step.id;
    did.push(step);
  }
  if (!sorted) did.sort((a, b) => a.id - b.id);
  const items: LogItem[] = [];
  let next = 0;
  let last = 'start';
  // A step comes after the message that was the newest when its turn began.
  const work = (before: number) => {
    const from = next;
    while (next < did.length && did[next].after < before) next++;
    if (next > from) items.push({type: 'work', key: `after-${last}`, steps: did.slice(from, next)});
  };
  const messages = thread(run, handle);
  for (let i = 0; i < messages.length; i++) {
    const message = messages[i];
    work(message.seq);
    items.push({type: 'message', message});
    last = message.id;
  }
  work(Infinity);
  return items;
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

function markOf(message: Message): Mark {
  let mark = MARKS.get(message);
  if (!mark) {
    mark = message.from === 'user' || message.from === ANSWERS ? {seq: message.seq, at: message.at} : {seq: message.seq};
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
  const out: Step[] = [];
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i];
    if (from && !stepAfter(step, from)) continue;
    if (to && stepAfter(step, to)) continue;
    out.push(step);
  }
  return out;
}

/** A part of a run as its chat draws it: a message in the main chat, or what the agent did between two of them,
 * how long that took and the subagents it first handed work to there. `key` stays the same while the part goes on. */
export type TurnPart =
  | {type: 'message'; message: Message}
  | {type: 'work'; key: string; from: Mark | null; to: Mark | null; ms: number; agents: string[]};

/**
 * A DM's run in order, or a channel's of its main messages alone: the main messages with the agent's work between each two of them, so what the person writes
 * while the agent works stands where they wrote it. A skill or automation line the agent made is a line of its own,
 * not a place the work splits. A subagent goes with the work it was started in and no later one, whenever it reports;
 * work after the last message shows only when subagents said something there, and the chat adds it while the agent
 * still works.
 */
export function dmTurn(run: Run): TurnPart[] {
  const out: TurnPart[] = [];
  let prev: Message | null = null;
  let agents: string[] = [];
  const seen = new Set<string>();
  const start = (handle: string) => {
    if (!led(handle) || seen.has(handle)) return;
    seen.add(handle);
    agents.push(handle);
  };
  /** When the newest of the subagents' messages since `prev` was written: 0 for none. */
  let aside = 0;
  const part = (to: Message | null, end: number) => {
    out.push({
      type: 'work', key: `work-${run.id}-${prev ? prev.id : 'start'}`, from: prev ? markOf(prev) : null, to: to ? markOf(to) : null,
      ms: prev ? Math.max(0, end - prev.at) : 0, agents,
    });
    agents = [];
    aside = 0;
  };
  const messages = run.messages;
  for (let i = 0; i < messages.length; i++) {
    const message = messages[i];
    if (!message.main) {
      start(message.from);
      for (const handle of message.to) start(handle);
      aside = message.at;
      continue;
    }
    if (message.kind === 'skill' || message.kind === 'scheduled') {
      out.push({type: 'message', message});
      continue;
    }
    if (prev || aside) part(message, message.at);
    out.push({type: 'message', message});
    prev = message;
  }
  if (aside) part(null, aside);
  return out;
}

/** The work a run goes on with while its agent is at work: after its newest message, with the key that work
 * keeps once the next message ends it. */
export function dmLive(run: Run): {key: string; from: Mark | null} {
  const messages = run.messages;
  for (let i = messages.length - 1; i >= 0; i--) {
    const message = messages[i];
    if (!message.main || message.kind === 'skill' || message.kind === 'scheduled') continue;
    return {key: `work-${run.id}-${message.id}`, from: markOf(message)};
  }
  return {key: `work-${run.id}-start`, from: null};
}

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
  let newlines = 0;
  let pos = output.length;
  let cutPos = -1;
  // Walk back `most` newlines to find the tail slice without allocating a full split array.
  while (pos > 0) {
    const found = output.lastIndexOf('\n', pos - 1);
    if (found < 0) break;
    newlines++;
    if (newlines === most) { cutPos = found; break; }
    pos = found;
  }
  if (cutPos < 0) return {text: output, lines: newlines + 1, cut: false};
  // Count remaining newlines in the skipped prefix using forward indexOf (SIMD-accelerated in V8).
  let scan = 0;
  while (scan < cutPos) {
    const next = output.indexOf('\n', scan);
    if (next < 0 || next >= cutPos) break;
    newlines++;
    scan = next + 1;
  }
  return {text: output.slice(cutPos + 1), lines: newlines + 1, cut: true};
}

/** A step of an agent's log, with what its command printed when it ran one, and when it started a sub-agent of its
 * CLI's own, what that sub-agent did. */
export type StepRow = {step: Step; output?: Step; inner?: StepRow[]};

/** Whether a tool step ran a command: it says so, or was given something that is not a list of files. */
function ranCommand(step: Step): boolean {
  if (step.body.startsWith('Running ')) return true;
  const detail = step.detail;
  if (!detail) return false;
  let start = 0;
  const len = detail.length;
  while (start <= len) {
    const nl = detail.indexOf('\n', start);
    const end = nl < 0 ? len : nl;
    const line = detail.slice(start, end).trim();
    if (line && !namesFile(line)) return true;
    if (nl < 0) break;
    start = nl + 1;
  }
  return false;
}

/**
 * Steps with what a command printed going with the command. A CLI tells a command, then what it printed; commands it
 * ran side by side it tells together, and then what each printed in the same order.
 */
function pairRows(steps: Step[]): StepRow[] {
  const rows: StepRow[] = [];
  let at = 0;
  const len = steps.length;
  while (at < len) {
    if (steps[at].kind !== 'output') {
      rows.push({step: steps[at++]});
      continue;
    }
    let end = at;
    while (end < len && steps[end].kind === 'output') end++;
    // The tools told just before, which have nothing printed yet.
    let from = rows.length;
    while (from > 0 && rows[from - 1].step.kind === 'tool' && !rows[from - 1].output) from--;
    const count = end - at;
    const toolCount = rows.length - from;
    if (toolCount > 0) {
      const commands: StepRow[] = [];
      for (let i = from; i < rows.length; i++) {
        if (ranCommand(rows[i].step)) commands.push(rows[i]);
      }
      if (commands.length >= count) {
        const startIdx = commands.length - count;
        for (let i = startIdx; i < commands.length; i++) commands[i].output = steps[at++];
      } else {
        const take = Math.min(toolCount, count);
        const startIdx = rows.length - take;
        for (let i = startIdx; i < rows.length; i++) rows[i].output = steps[at++];
      }
    }
    // What nothing in sight printed, as the first of a page of a long log, stands alone.
    while (at < end) rows.push({step: steps[at++]});
  }
  return rows;
}

const NO_PICTURES: MessageImage[] = [];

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
  let calls: Set<string> | null = null;
  for (let i = 0; i < steps.length; i++) {
    const call = steps[i].call;
    if (call) (calls ??= new Set()).add(call);
  }
  if (!calls) return pairRows(steps);
  const own: Step[] = [];
  const within = new Map<string, Step[]>();
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i];
    const parent = step.within;
    if (!parent || !calls.has(parent) || parent === step.call) {
      own.push(step);
      continue;
    }
    const list = within.get(parent);
    if (list) list.push(step);
    else within.set(parent, [step]);
  }
  const nest = (list: Step[]): StepRow[] => {
    const rows = pairRows(list);
    for (let i = 0; i < rows.length; i++) {
      const call = rows[i].step.call;
      if (!call) continue;
      const inner = within.get(call);
      if (inner) {
        within.delete(call);
        rows[i].inner = nest(inner);
      }
    }
    return rows;
  };
  return nest(own);
}
