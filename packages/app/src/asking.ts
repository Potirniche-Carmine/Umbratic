import type {AskQuestion, Asking} from './protocol';

/** What an agent's CLI asks, in a line: a question to the person in its own words, or who asks to use which tool and
 * what it would do with it. */
export function askLine(asking: Asking): string {
  const first = asking.questions?.[0];
  if (first) return `${asking.agent} asks: ${first.question}`;
  const asks = `${asking.agent} asks to use ${asking.tool}`;
  return asking.detail ? `${asks}: ${asking.detail}` : asks;
}

/** Whether one click on an option answers it: a single question, one choice. Otherwise choices wait for Send. */
export function answersAtOnce(questions: AskQuestion[]): boolean {
  return questions.length === 1 && !questions[0].multiSelect;
}

/** One question's answer: the chosen labels joined, with what the person wrote under Other in place of a single choice
 * or after the chosen ones. Empty while it has none. */
function answerOf(question: AskQuestion, chosen: string[] | undefined, other: string | undefined): string {
  const own = other?.trim() ?? '';
  if (!question.multiSelect) return own || chosen?.[0] || '';
  return [...(chosen ?? []), ...(own ? [own] : [])].join(', ');
}

/** The answers `channels.allow` takes: question text → answer, for each question by its place in the list. */
export function answersOf(questions: AskQuestion[], chosen: Record<number, string[]>, other: Record<number, string>): Record<string, string> {
  const answers: Record<string, string> = {};
  questions.forEach((question, index) => {
    const answer = answerOf(question, chosen[index], other[index]);
    if (answer) answers[question.question] = answer;
  });
  return answers;
}

/** Whether every question has an answer, so Send may send them. */
export function ready(questions: AskQuestion[], chosen: Record<number, string[]>, other: Record<number, string>): boolean {
  return questions.length > 0 && questions.every((question, index) => !!answerOf(question, chosen[index], other[index]));
}

/** The question after `from` that still has no answer, going round to the first; null when every one has one. */
export function nextUnanswered(questions: AskQuestion[], chosen: Record<number, string[]>, other: Record<number, string>, from: number): number | null {
  for (let step = 1; step <= questions.length; step++) {
    const index = (from + step) % questions.length;
    if (!answerOf(questions[index], chosen[index], other[index])) return index;
  }
  return null;
}
