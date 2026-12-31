import type {Approval, AskQuestion, Asking} from './protocol';

/** What an agent would do with the app it asks about: open it, or use the one that is open. */
export function appVerb(asking: Asking): 'open' | 'use' {
  return asking.tool === 'Use app' ? 'use' : 'open';
}

/** What is always allowed as Settings lists it: the apps, then the rest, by name; a group with nothing in it is left out. */
export function approvalGroups(kept: Approval[]): Approval[][] {
  const named = [...kept].sort((a, b) => a.name.localeCompare(b.name));
  return [named.filter(item => item.kind === 'app'), named.filter(item => item.kind !== 'app')].filter(group => group.length > 0);
}

/** The header of what an agent's CLI asks, before any command or detail. */
export function askHead(asking: Asking): string {
  const first = asking.questions?.at(0);
  if (first) return `${asking.agent} asks: ${first.question}`;
  if (asking.app) return `${asking.agent} wants to ${appVerb(asking)} ${asking.app.name}`;
  return `${asking.agent} asks to use ${asking.tool}`;
}

/** The full trimmed detail of a permission prompt, keeping newlines for expanded inspection. */
export function askDetail(asking: Asking): string {
  return asking.detail.trim();
}

/** What an agent's CLI asks, in a single line: a question to the person in its own words, or who asks to use which tool and
 * what it would do with it, or which app to open or use. In `detail`, a ↵ marks each line
 * break, so that a command of several lines never reads as one in a chip or a notice. */
export function askLine(asking: Asking): string {
  const head = askHead(asking);
  if (asking.questions?.at(0)) return head;
  const raw = asking.app ? (asking.app.command ?? '') : askDetail(asking);
  const flat = raw.replace(/[^\S\n]*\n\s*/g, ' ↵ ').replace(/\s+/g, ' ');
  return flat ? `${head}: ${flat}` : head;
}

/** How many lines a permission prompt's detail has when it has several, to mark them where not all show; else ''. */
export function askLines(asking: Asking): string {
  const lines = askDetail(asking).split('\n').length;
  return lines > 1 ? `${lines} lines` : '';
}

/** Whether a scrolled view still has something below what it shows. */
export function moreBelow(offset: number, viewHeight: number, contentHeight: number): boolean {
  return viewHeight > 0 && contentHeight - viewHeight - offset > 2;
}

/** Whether a compact single-line permission chip overflows its room (`maxChipWidth`) or spans multiple lines. */
export function askIsClipped(asking: Asking, chipWidth: number, maxChipWidth: number): boolean {
  const detail = askDetail(asking);
  if (!detail) return false;
  if (/[\r\n]/.test(detail)) return true;
  if (chipWidth > 0 && maxChipWidth > 0) return chipWidth >= maxChipWidth - 4;
  return askLine(asking).length > 80;
}

/** Whether a compact multi-line permission card (such as on the phone) should offer expanding to the full command. */
export function askIsLong(asking: Asking, maxChars = 96): boolean {
  const detail = askDetail(asking);
  if (!detail) return false;
  return /[\r\n]/.test(detail) || askLine(asking).length > maxChars;
}

/** Whether one click on an option answers it: a single question, one choice. Otherwise choices wait for Send. */
export function answersAtOnce(questions: AskQuestion[]): boolean {
  return questions.length === 1 && !questions.at(0)?.multiSelect;
}

/** One question's answer: the chosen labels joined, with what the person wrote under Other in place of a single choice
 * or after the chosen ones. Empty while it has none. */
function answerOf(question: AskQuestion, chosen: string[] | undefined, other: string | undefined): string {
  const own = other?.trim() ?? '';
  if (!question.multiSelect) return own.length > 0 ? own : (chosen?.at(0) ?? '');
  return [...(chosen ?? []), ...(own ? [own] : [])].join(', ');
}

/** The answers `channels.allow` takes: question text → answer, for each question by its place in the list. */
export function answersOf(questions: AskQuestion[], chosen: Partial<Record<number, string[]>>, other: Partial<Record<number, string>>): Record<string,
  string> {
  const answers: Record<string, string> = {};
  for (const [index, question] of questions.entries()) {
    const answer = answerOf(question, chosen[index], other[index]);
    if (answer) answers[question.question] = answer;
  }
  return answers;
}

/** Whether every question has an answer, so Send may send them. */
export function ready(questions: AskQuestion[], chosen: Partial<Record<number, string[]>>, other: Partial<Record<number, string>>): boolean {
  return questions.length > 0 && questions.every((question, index) => Boolean(answerOf(question, chosen[index], other[index])));
}

/** The question after `from` that still has no answer, going round to the first; null when every one has one. */
export function nextUnanswered(questions: AskQuestion[], chosen: Partial<Record<number, string[]>>, other: Partial<Record<number, string>>,
  from: number): number | null {
  for (let step = 1; step <= questions.length; step++) {
    const index = (from + step) % questions.length;
    const question = questions.at(index);
    if (question && !answerOf(question, chosen[index], other[index])) return index;
  }
  return null;
}

/** What the button under several questions does from the one at `at`: goes to the next still without an answer, or sends
 * them all once there is none. `on` once the question shown has its answer. */
export function stepOf(answered: boolean[], at: number): {label: 'Next' | 'Send'; on: boolean} {
  return {label: answered.some((done, index) => !done && index !== at) ? 'Next' : 'Send', on: Boolean(answered.at(at))};
}
