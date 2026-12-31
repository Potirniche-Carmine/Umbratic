import type {Agent, Message, Provider, Step} from './protocol';
import {markOf, outputEnd, stepAfter, stepPictures, stepRows, stepsBetween, took, type Mark, type StepRow} from './runSteps';
import {SUBAGENT, agentModelName, authorModelName, roleLabel} from './team';

export {outputEnd, stepAfter, stepPictures, stepRows, stepsBetween, took, type Mark, type StepRow};

/** Everything one request set off, in the order it was written. */
export type Run = {id: string; messages: Message[]};

/** The channel's messages grouped by run, runs in the order they started: the same runs for the same list. */
export function groupRuns(messages: Message[]): Run[] {
  if (!messages.length) return [];
  const ordered = messages.every((m, i) => i === 0 || m.seq >= (messages.at(i - 1)?.seq ?? 0))
    ? messages
    : [...messages].sort((a, b) => a.seq - b.seq);
  const runs = new Map<string, Run>();
  for (const message of ordered) {
    let run = runs.get(message.runId);
    if (!run) {
      run = {id: message.runId, messages: []};
      runs.set(message.runId, run);
    }
    run.messages.push(message);
  }
  return [...runs.values()];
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
  for (const [index, run] of runs.entries()) {
    const author = run.messages.find(m => m.main && m.from === 'lead' && m.author)?.author;
    const fallback = index === runs.length - 1 ? now : null;
    const name = author ? authorModelName(author, 'lead', [], providers) : fallback;
    if (!name) continue;
    if (last !== null && name !== last) out[run.id] = name;
    last = name;
  }
  return {runs: out, next: last !== null && now !== null && now !== last ? now : null};
}

/** Whether it is one of the team the lead hands work to. */
const led = (handle: string) => handle !== 'lead' && handle !== 'user';

/** The sub-agents a run's delegation went through, in the order they first appear. */
export function subAgents(run: Run): string[] {
  const seen = new Set<string>();
  for (const m of run.messages) {
    if (m.main) continue;
    if (led(m.from)) seen.add(m.from);
    for (const handle of m.to) if (led(handle)) seen.add(handle);
  }
  return [...seen];
}

/** One sub-agent's thread in a run: what it was handed, what it said, what was said back, and direct user messages. */
export function thread(run: Run, handle: string): Message[] {
  return run.messages.filter(m =>
    m.main
      ? m.from === 'user' && led(handle) && m.to.at(0) === handle
      : m.from === handle || m.to.includes(handle),
  );
}

/** The reviewer's verdict on the run: passed when the last review of every reviewed worker passed. Null without reviews. */
export function review(run: Run): {passed: boolean; by: string} | null {
  const last = new Map<string, Message>();
  let newest: Message | null = null;
  for (const item of run.messages) {
    if (item.kind !== 'review') continue;
    last.set(item.to.at(0) ?? '', item);
    newest = item;
  }
  if (!newest) return null;
  return {passed: [...last.values()].every(item => item.verdict === 'pass'), by: newest.author?.name ?? 'Reviewer'};
}

/** "Worker 1", "Worker 1 and Worker 2", "Worker 1, Worker 2 and Worker 3". */
export function names(handles: string[]): string {
  const labels = handles.map(roleLabel);
  if (labels.length <= 1) return labels.at(0) ?? '';
  if (labels.length === 2) return `${labels.at(0) ?? ''} and ${labels.at(1) ?? ''}`;
  return `${labels.slice(0, -1).join(', ')} and ${labels.at(-1) ?? ''}`;
}

const WORKER_QUESTION = /^(?:[*_`#>\s]*)(?:@lead(?:[*_`#>:,—–\-\s]+))?QUESTION[*_` ]*:/i;
const QUESTION = /^[*_`#>\s]*QUESTION[*_`#>\s]*:[*_`\s]*(.*?)[*_`\s]*$/i;
/** A line that asks: one that ends in a question mark, in bold or not, with or without a note in brackets after it. A
 * heading is a title, and asks nothing. */
const ASKS = /^(?!\s*#)[*_`>\s]*(.*[?\uff1f])[*_`\s]*(\([^()]*\))?[*_`\s]*$/;
const CHOICE = /^ ?(?:[-*+]|\d+[.)])[ \t]+(.*\S)\s*$/;
/** A line set in under a list item: more of that item. */
const SET_IN = /^(?: {2}|\t)/;
const LEADING_INDEX = /^\[\d+\]\s*/;
const RECOMMENDED_START = /^\((?:recommended|default)\)\s+/i;
const RECOMMENDED_END = /\s*\((?:recommended|default)\)\s*$/i;

/** One choice under a question: what the person picks, and what picking it means, when the lead said. */
export type Choice = {label: string; detail: string};
/** One question and its choices, as parsed from the end of an agent's answer. */
export type ParsedQuestion = {ask: string; choices: Choice[]};
/** One or more consecutive questions at the end of an agent's answer, with any prose before the first one. */
export type ParsedQuestions = {before: string; questions: ParsedQuestion[]};

function formatDetail(...words: string[]): string {
  return words.map(w => w.trim()).filter(Boolean).join(' ').replace(/^\p{Ll}/u, c => c.toUpperCase());
}

/**
 * `SQLite (recommended): one file, nothing to install`, with the label in bold or not and a dash for the colon.
 * Strips leading `[1] ` index tags emitted by some CLIs.
 * `more` is what the agent set in under the item: the rest of what choosing it means.
 */
function choiceOf(raw: string, more: string): Choice {
  const text = raw.replace(LEADING_INDEX, '').trim();
  const bold = /^\*\*(.+?)\*\*\s*(?:[:\u2014\u2013-]\s*)?(.*)$/.exec(text);
  if (bold) {
    const [, label = '', rest = ''] = bold;
    return {label: label.replace(/:$/, '').trim(), detail: formatDetail(rest, more)};
  }
  const split = /^(.+?)(?::\s+|\s+[\u2014\u2013-]\s+)(.+)$/.exec(text);
  if (split) {
    const [, label = '', rest = ''] = split;
    return {label: label.trim(), detail: formatDetail(rest, more)};
  }
  return {label: text, detail: formatDetail(more)};
}

function scanTrailingChoices(lines: string[], limit: number): {choices: Choice[]; askIdx: number; trailingMore: boolean} {
  const choices: Choice[] = [];
  let more: string[] = [];
  let askIdx = -1;
  for (let i = limit - 1; i >= 0; i--) {
    const line = lines.at(i) ?? '';
    if (!line.trim()) continue;
    if (SET_IN.test(line)) {
      more.unshift(line.trim());
      continue;
    }
    const choice = CHOICE.exec(line);
    if (!choice) {
      askIdx = i;
      break;
    }
    const [, text = ''] = choice;
    choices.unshift(choiceOf(text, more.join(' ')));
    more = [];
  }
  return {choices, askIdx, trailingMore: more.length > 0};
}

/** Parses one trailing `(askLine, choices[])` block ending at `limit`, returning the block and where to scan before it. */
function trailingQuestion(lines: string[], limit: number): {item: ParsedQuestion; nextLimit: number} | null {
  const {choices, askIdx, trailingMore} = scanTrailingChoices(lines, limit);
  if (askIdx < 0 || choices.length < 2 || trailingMore) return null;
  const askLine = lines.at(askIdx) ?? '';
  const asks = QUESTION.exec(askLine) ?? ASKS.exec(askLine);
  const ask = asks?.slice(1).filter(Boolean).join(' ');
  return ask ? {item: {ask, choices}, nextLimit: askIdx} : null;
}

/**
 * One or more consecutive questions an agent ends its answer with, each a line ending in `?` (or starting with
 * `QUESTION:`) followed by two or more list choices, with nothing after the last list. `before` is any prose above the
 * first question.
 */
export function questionsOf(body: string): ParsedQuestions | null {
  if (body.length < 10) return null;
  const lines = body.replace(/\r\n?/g, '\n').split('\n');
  const questions: ParsedQuestion[] = [];
  let limit = lines.length;
  while (limit > 0) {
    const found = trailingQuestion(lines, limit);
    if (!found) break;
    questions.unshift(found.item);
    limit = found.nextLimit;
  }
  if (!questions.length) return null;
  return {before: lines.slice(0, limit).join('\n').trim(), questions};
}

/** A single trailing question at the end of an agent's answer, or null. */
export function question(body: string): {before: string; ask: string; choices: Choice[]} | null {
  const lines = body.replace(/\r\n?/g, '\n').split('\n');
  const found = trailingQuestion(lines, lines.length);
  if (!found) return null;
  return {before: lines.slice(0, found.nextLimit).join('\n').trim(), ask: found.item.ask, choices: found.item.choices};
}

/** A choice as the person sends it: without any leading `[1]` index or `(Recommended)` / `(Default)` tag. */
export function chosen(label: string): string {
  return label.replace(LEADING_INDEX, '').replace(RECOMMENDED_START, '').replace(RECOMMENDED_END, '').trim();
}

/** Whether the lead marked a choice as the one it recommends. */
export function recommended(label: string): boolean {
  const stripped = label.replace(LEADING_INDEX, '').trim();
  return RECOMMENDED_START.test(stripped) || RECOMMENDED_END.test(stripped);
}

/** Formats answers submitted from an inline question card into a clean reply for the agent. */
export function formatQuestionAnswers(questions: ParsedQuestion[], answers: Partial<Record<number, string>>): string {
  if (questions.length === 1) return (answers[0] ?? '').trim();
  return questions.map((q, i) => `${i + 1}. ${q.ask}\n${(answers[i] ?? '').trim()}`).filter(Boolean).join('\n\n');
}

function parseStructuredAnswers(trimmed: string, count: number): Record<number, string> | null {
  const answers: Record<number, string> = {};
  const blocks = trimmed.split(/\n{2,}/);
  let matched = 0;
  for (const block of blocks) {
    const nl = block.indexOf('\n');
    if (nl < 0) continue;
    const numbered = /^(\d+)\.\s*(.+)$/.exec(block.slice(0, nl).trim());
    const val = block.slice(nl + 1).trim();
    if (!numbered || !val) continue;
    const idx = Number(numbered[1]) - 1;
    if (idx >= 0 && idx < count) {
      answers[idx] = val;
      matched++;
    }
  }
  return matched > 0 && matched === blocks.length ? answers : null;
}

/**
 * Matches a user reply back to the questions in an inline card. `fromCard` is true when the reply matches a clicked
 * option or our structured multi-question card submission, so the UI can show the answered card cleanly without
 * duplicating the clicked text as a separate chat bubble.
 */
export function matchQuestionAnswers(reply: string, questions: ParsedQuestion[]): {answers: Record<number, string>; fromCard: boolean} {
  const trimmed = reply.trim();
  if (!trimmed) return {answers: {}, fromCard: false};
  // Legacy single-line reply (e.g. clicking only the last question before multi-question support): match against any question.
  const cleanReply = chosen(trimmed);
  const first = questions.at(0);
  if (questions.length === 1 && first) {
    const hit = first.choices.find(c => chosen(c.label) === cleanReply || c.label.trim() === trimmed);
    return hit ? {answers: {0: chosen(hit.label)}, fromCard: true} : {answers: {0: trimmed}, fromCard: false};
  }
  const structured = parseStructuredAnswers(trimmed, questions.length);
  if (structured) return {answers: structured, fromCard: true};
  for (let i = questions.length - 1; i >= 0; i--) {
    const hit = questions.at(i)?.choices.find(c => chosen(c.label) === cleanReply || c.label.trim() === trimmed);
    if (hit) return {answers: {[i]: chosen(hit.label)}, fromCard: true};
  }
  return {answers: {[questions.length - 1]: trimmed}, fromCard: false};
}

const who = (handle: string) => (handle === 'user' ? 'You' : roleLabel(handle));

function reviewCaption(message: Message, others: string, reader?: string): {text: string; tone: 'pass' | 'fail'} {
  let label = 'Review';
  if (message.from === reader) label = message.to.includes('lead') ? 'Completion review' : `Review of ${others}`;
  return message.verdict === 'pass' ? {text: `${label} · Passed`, tone: 'pass'} : {text: `${label} · Sent back`, tone: 'fail'};
}

function reportCaption(message: Message, others: string, from: string, toReader: boolean): {text: string; tone: 'plain'} {
  const isQuestion = message.to.includes('lead') && WORKER_QUESTION.test(message.body);
  const noun = isQuestion ? 'Question' : 'Report';
  const prep = isQuestion ? 'for' : 'to';
  return {text: toReader ? `${noun} from ${from}` : `${noun} ${prep} ${others}`, tone: 'plain'};
}

/** The gray line over a message in a thread, saying what it is. In the thread of `reader`, a report it was given
 * says who wrote it, and a review it wrote says whose work it is of. */
export function caption(message: Message, reader?: string): {text: string; tone: 'plain' | 'pass' | 'fail' | 'error'} {
  const others = message.to.map(who).join(', ');
  const from = who(message.from);
  const toReader = Boolean(reader && message.to.includes(reader));
  switch (message.kind) {
    case 'task': return {text: `Task from ${from}`, tone: 'plain'};
    case 'report': return reportCaption(message, others, from, toReader);
    case 'review': return reviewCaption(message, others, reader);
    case 'error': return {text: 'Error', tone: 'error'};
    case 'message':
    case 'skill':
    case 'scheduled':
    case 'automation':
    case 'moved':
      return {text: `${from} to ${others}`, tone: 'plain'};
  }
}

/** Who the quiet line that keeps the person's answers to an agent's questions in the chat is from. */
export const ANSWERS = 'answers';

/** The person's answers to an agent's questions, as the chat keeps them once sent: each question with what they chose
 * or wrote for it. Null for any other message. */
export function answeredOf(message: Message): {question: string; answer: string}[] | null {
  if (message.from !== ANSWERS) return null;
  try {
    const parsed: unknown = JSON.parse(message.body);
    if (!parsed || typeof parsed !== 'object' || !('questions' in parsed) || !Array.isArray(parsed.questions)) return [];
    const str = (v: unknown) => (typeof v === 'string' || typeof v === 'number' ? String(v) : '');
    return parsed.questions.map((item: unknown) => {
      if (!item || typeof item !== 'object') return {question: '', answer: ''};
      return {
        question: 'question' in item ? str(item.question) : '',
        answer: 'answer' in item ? str(item.answer) : '',
      };
    });
  } catch {
    return [];
  }
}

/** A message another chat's agent sent this one, as the chat shows it: the chat it came from, by name and by its id
 * after the lead's handle when the message has it, and what it said. Null for any other message. */
export function peerOf(message: Message): {name: string; chatId: string | null; body: string} | null {
  if (message.from !== 'peer') return null;
  const said = /^\[From (.+?)\]: ?/.exec(message.body);
  return {
    name: said?.[1] ?? 'another chat',
    chatId: message.to.at(1) ?? null,
    body: said ? message.body.slice(said[0].length) : message.body,
  };
}

/** A review as the threads show it: without its `VERDICT:` line, the last one, which the line over it already says.
 * A verdict line that says more than the verdict stays. */
export function reviewBody(body: string): string {
  const lines = body.split('\n');
  for (let i = lines.length - 1; i >= 0; i--) {
    const bare = (lines.at(i) ?? '').trim().replace(/^[*`_# ]+|[*`_# ]+$/g, '');
    if (!/^VERDICT/i.test(bare)) continue;
    if (/^VERDICT[:*` ]*(PASS|FAIL)[.!]?$/i.test(bare)) {
      lines.splice(i, 1);
      return lines.join('\n').trim();
    }
    break;
  }
  return body.trim();
}

function stripLeadingMention(normalized: string, targets: Set<string>): string {
  const firstNl = normalized.indexOf('\n');
  const firstLine = firstNl >= 0 ? normalized.slice(0, firstNl).trim() : normalized;
  const solo = /^@([A-Za-z][\w-]*)[:.,]?$/.exec(firstLine.replace(/^[*`_]+|[*`_]+$/g, ''));
  if (solo?.[1] && targets.has(solo[1].toLowerCase())) return firstNl >= 0 ? normalized.slice(firstNl + 1).trim() : '';
  const inlineLead = /^@([A-Za-z][\w-]*)[:,]?\s+(.*)$/.exec(firstLine);
  if (!inlineLead) return normalized;
  const [, handle = '', rest = ''] = inlineLead;
  if (!targets.has(handle.toLowerCase())) return normalized;
  return firstNl >= 0 ? `${rest}\n${normalized.slice(firstNl + 1)}`.trim() : rest.trim();
}

/**
 * The message body as a sub-agent thread card shows it: strips redundant routing lines that the card header already
 * states (such as a standalone `@reviewer` line at the top of a report, or a bare `VERDICT:` line at the end of a review).
 */
export function threadBody(message: Message): string {
  if (message.kind === 'review') return reviewBody(message.body);
  if ((message.kind !== 'report' && message.kind !== 'task') || !message.to.length) return message.body;
  const trimmed = message.body.trim();
  if (!trimmed) return '';
  return stripLeadingMention(trimmed.replace(/\r\n?/g, '\n'), new Set(message.to.map(h => h.toLowerCase())));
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
  const lines = body.split('\n');
  if (body.length <= WHOLE_CHARS && lines.length <= WHOLE_LINES) return null;
  let cut = lines.slice(0, FIRST_LINES).join('\n');
  if (cut.length > FIRST_CHARS) {
    const brk = cut.lastIndexOf('\n', FIRST_CHARS);
    const space = cut.lastIndexOf(' ', FIRST_CHARS);
    let at = FIRST_CHARS;
    if (brk > 0) at = brk;
    else if (space > 0) at = space;
    cut = cut.slice(0, at);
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
  for (const line of body.split('\n')) {
    const words = line.replace(/^[\s#>*_`-]+|[\s*_`]+$/g, '');
    if (words) return words;
  }
  return '';
}

function makeWorkFlusher(steps: Step[], runId: string, handle: string, items: LogItem[]) {
  const did = steps.filter(s => s.runId === runId && s.handle === handle).sort((a, b) => a.id - b.id);
  let next = 0;
  let last = 'start';
  return {
    flush(before: number) {
      const from = next;
      while (next < did.length && (did.at(next)?.after ?? Infinity) < before) next++;
      if (next > from) items.push({type: 'work', key: `after-${last}`, steps: did.slice(from, next)});
    },
    mark(id: string) { last = id; },
  };
}

/** The lead's whole log in a run: its tool steps and the messages to and from it in order, with a row for each
 * subagent where it first handed it work. It leaves out what the person wrote and what the lead wrote them, which the
 * chat shows, and tasks and reviewer handoffs, which are in those agents' own logs. */
export function leadLog(run: Run, steps: Step[]): LogItem[] {
  const items: LogItem[] = [];
  const handed = new Set<string>();
  // A step comes after the message that was the newest when its turn began.
  const work = makeWorkFlusher(steps, run.id, 'lead', items);
  for (const message of run.messages) {
    if (message.from === 'user' || message.from === ANSWERS || message.kind === 'skill' || message.kind === 'scheduled') continue;
    if (message.from === 'lead' && !message.main && (message.kind === 'task' || message.to.includes('reviewer'))) {
      const handle = message.kind === 'task' && message.to.length === 1 ? message.to.at(0) : undefined;
      if (handle && SUBAGENT.test(handle) && !handed.has(handle)) {
        handed.add(handle);
        work.flush(message.seq);
        items.push({type: 'agent', handle, asked: opening(threadBody(message))});
        work.mark(message.id);
      }
      continue;
    }
    if (message.from !== 'lead' && !message.to.includes('lead')) continue;
    work.flush(message.seq);
    if (!(message.from === 'lead' && message.main)) items.push({type: 'message', message});
    work.mark(message.id);
  }
  work.flush(Infinity);
  return items;
}

/** One sub-agent's whole log in a run: its thread, with what it did in each turn where it did it. */
export function agentLog(run: Run, handle: string, steps: Step[]): LogItem[] {
  const items: LogItem[] = [];
  const work = makeWorkFlusher(steps, run.id, handle, items);
  for (const message of thread(run, handle)) {
    work.flush(message.seq);
    items.push({type: 'message', message});
    work.mark(message.id);
  }
  work.flush(Infinity);
  return items;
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
  let agents = new Set<string>();
  const seen = new Set<string>();
  let aside = 0;
  const pushWork = (to: Message | null, end: number) => {
    out.push({
      type: 'work', key: `work-${run.id}-${prev ? prev.id : 'start'}`,
      from: prev ? markOf(prev) : null, to: to ? markOf(to) : null,
      ms: prev ? Math.max(0, end - prev.at) : 0, agents: [...agents],
    });
    agents = new Set();
    aside = 0;
  };
  const collect = (list: string[]) => {
    for (const h of list) {
      if (led(h) && !seen.has(h)) {
        seen.add(h);
        agents.add(h);
      }
    }
  };
  for (const message of run.messages) {
    if (!message.main) {
      collect([message.from, ...message.to]);
      aside = message.at;
      continue;
    }
    if (message.kind === 'skill' || message.kind === 'scheduled') {
      out.push({type: 'message', message});
      continue;
    }
    if (prev || aside) pushWork(message, message.at);
    out.push({type: 'message', message});
    prev = message;
  }
  if (aside) pushWork(null, aside);
  return out;
}

/** The work a run goes on with while its agent is at work: after its newest message, with the key that work
 * keeps once the next message ends it. */
export function dmLive(run: Run): {key: string; from: Mark | null} {
  for (let i = run.messages.length - 1; i >= 0; i--) {
    const m = run.messages.at(i);
    if (m?.main && m.kind !== 'skill' && m.kind !== 'scheduled') {
      return {key: `work-${run.id}-${m.id}`, from: markOf(m)};
    }
  }
  return {key: `work-${run.id}-start`, from: null};
}
