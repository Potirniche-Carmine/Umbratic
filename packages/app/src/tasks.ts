import type {Channel, Message, Provider, Step, Task, TaskStatus} from './protocol';
import {roleLabel} from './team';

/** Tasks in the order they were started: by their number in the channel. */
function byNumber(a: Task, b: Task): number {
  return (Number(a.id) || 0) - (Number(b.id) || 0) || a.createdAt - b.createdAt;
}

function newestLeadAtOrBefore(leads: Message[], rootSeq: number): Message | undefined {
  let lo = 0;
  let hi = leads.length - 1;
  let best = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    const item = leads.at(mid);
    if (item && item.seq <= rootSeq) {
      best = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return best >= 0 ? leads.at(best) : undefined;
}

/**
 * Which message of the main chat each task's row hangs under, by message id: the lead's message whose `seq` is the
 * task's `rootSeq`; failing that, the newest lead message at or before it; failing that (the lead has said nothing
 * yet, or that message is not loaded), the message the task was started after, so that it stays there. `main` is the
 * main chat, oldest first. Only a task still under way has a row: once the lead is done with it, it has none.
 */
export function placeTasks(main: Message[], all: Task[]): Record<string, Task[]> {
  const out: Record<string, Task[]> = {};
  const first = main.at(0);
  if (!all.length || !first) return out;
  const tasks = all.filter(taskOpen);
  if (!tasks.length) return out;
  const leads = main.filter(m => m.from === 'lead');
  const ordered = [...tasks].sort(byNumber);
  for (const task of ordered) {
    const anchor = newestLeadAtOrBefore(leads, task.rootSeq)
      ?? main.reduce((under, message) => (message.at <= task.createdAt ? message : under), first);
    (out[anchor.id] ??= []).push(task);
  }
  return out;
}

/** A task's thread, oldest first: the lead's prompt, the reports, the reviews, the lead's messages and the person's. */
export function taskThread(messages: Message[], taskId: string): Message[] {
  const out = messages.filter(message => message.thread === taskId);
  return out.sort((a, b) => a.seq - b.seq);
}

const WORDS: Record<TaskStatus, string> = {
  working: 'Working', waiting: 'Waiting', done: 'Done', failed: 'Failed',
  stopped: 'Stopped', paused: 'Paused', queued: 'Queued', reviewing: 'Reviewing',
};

/** A task's status in one word, as its row and its thread say it. */
export function statusWord(status: TaskStatus): string {
  return WORDS[status];
}

const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

/** A time of day as a clock says it, "3:40 PM", with its weekday first when it is not today: "Tuesday 9:05 AM". */
export function clockTime(ms: number, now = Date.now()): string {
  const at = new Date(ms);
  const hours = at.getHours();
  const time = `${hours % 12 || 12}:${String(at.getMinutes()).padStart(2, '0')} ${hours < 12 ? 'AM' : 'PM'}`;
  return new Date(now).toDateString() === at.toDateString() ? time : `${DAYS.at(at.getDay()) ?? ''} ${time}`;
}

/** "Paused until 3:40 PM", or "Limit reset" once that time has passed. */
export function pausedUntil(until: number, now = Date.now()): string {
  return until <= now ? 'Limit reset' : `Paused until ${clockTime(until, now)}`;
}

/** What a task's row and its thread say of where it stands: "Paused until 3:40 PM" for one paused at a usage limit, or
 * "Waiting on lead" when it reported back or its changes are held up: a task never waits on the person. */
export function taskStatusLabel(task: Pick<Task, 'status' | 'resumesAt'>, now = Date.now()): string {
  if (task.status === 'paused' && task.resumesAt) return pausedUntil(task.resumesAt, now);
  if (task.status === 'waiting') return 'Waiting on lead';
  return statusWord(task.status);
}

function names(ids: string[], providers: Pick<Provider, 'id' | 'name'>[]): string {
  const all = ids.map(id => providers.find(provider => provider.id === id)?.name ?? id);
  return all.length > 1 ? `${all.slice(0, -1).join(', ')} and ${all.at(-1) ?? ''}` : all.join('');
}

/** The line at the foot of a chat a usage limit paused, its lead or only tasks of its team: "Paused until 3:40 PM ·
 * Claude Code and Codex limits", or "Limit reset" while it waits for the person to continue it. */
export function pausedLine(channel: Pick<Channel, 'waiting' | 'pausedUntil' | 'pausedBy' | 'tasksPaused'>, providers: Pick<Provider, 'id' | 'name'>[],
  tasks: Pick<Task, 'status' | 'resumesAt'>[] = [], now = Date.now()): string | null {
  if (channel.waiting === 'limit') return 'Limit reset';
  if (!channel.pausedUntil) {
    const next = channel.tasksPaused ? tasks.flatMap(task => (task.status === 'paused' && task.resumesAt ? [task.resumesAt] : [])) : [];
    return next.length ? pausedUntil(Math.min(...next), now) : null;
  }
  const until = pausedUntil(channel.pausedUntil, now);
  if (!channel.pausedBy.length || channel.pausedUntil <= now) return until;
  return `${until} · ${names(channel.pausedBy, providers)} ${channel.pausedBy.length === 1 ? 'limit' : 'limits'}`;
}

export type ChatLimit =
  | {kind: 'paused'; line: string; auto: boolean; onAuto?: (on: boolean) => void}
  | {kind: 'reset'; line: string; onContinue?: () => void};

export function chatLimit(channel: Pick<Channel, 'waiting' | 'autoContinue'>, line: string | null, onAuto?: (on: boolean) => void, onContinue?: () => void): ChatLimit | null {
  if (!line) return null;
  return channel.waiting === 'limit' ? {kind: 'reset', line, onContinue} : {kind: 'paused', line, auto: channel.autoContinue, onAuto};
}

/** The next message to offer the person in the empty message box of a chat, once its agents are done and wait for
 * nothing but a message. */
export function suggestedReply(channel: Pick<Channel, 'suggestion' | 'working' | 'pausedUntil' | 'asking' | 'waiting'>, on: boolean): string | null {
  if (!on || !channel.suggestion || channel.working || channel.pausedUntil || channel.asking) return null;
  return channel.waiting === 'limit' || channel.waiting === 'stopped' ? null : channel.suggestion;
}

function parseMoved(body: string): {from?: string; to?: string; until?: number} {
  try {
    const raw: unknown = JSON.parse(body);
    if (!raw || typeof raw !== 'object') return {};
    return {
      from: 'from' in raw && typeof raw.from === 'string' ? raw.from : undefined,
      to: 'to' in raw && typeof raw.to === 'string' ? raw.to : undefined,
      until: 'until' in raw && typeof raw.until === 'number' ? raw.until : undefined,
    };
  } catch { return {}; }
}

/** A `moved` message as its thread says it: "Moved to Codex: Claude Code is at its limit until 3:40 PM." */
export function movedLine(body: string, providers: Pick<Provider, 'id' | 'name'>[], now = Date.now()): string {
  const moved = parseMoved(body);
  const to = moved.to ? names([moved.to], providers) : 'another CLI';
  const from = moved.from ? names([moved.from], providers) : 'Its CLI';
  return `Moved to ${to}: ${from} is at its limit${moved.until ? ` until ${clockTime(moved.until, now)}` : ''}.`;
}

/** "Task 3". */
export function taskName(task: Pick<Task, 'id'>): string { return `Task ${task.id}`; }
/** "1 reply", "3 replies". */
export function repliesLabel(count: number): string { return count === 1 ? '1 reply' : `${count} replies`; }
/** It still takes replies: one that is done or stopped is over. */
export function taskOpen(task: Pick<Task, 'status'>): boolean { return task.status !== 'done' && task.status !== 'stopped'; }
/** What the thread's message box says: whom a reply goes to, or that the task is over. */
export function replyPlaceholder(task: Pick<Task, 'status' | 'handle'>): string { return taskOpen(task) ? `Reply to ${roleLabel(task.handle)}…`
  : 'This task is over'; }
/** Whether a channel waits on the person: its lead asked, its run stopped, or an agent asks before it uses a
 * tool. Its tasks wait on the lead. */
export function needsYou(channel: Pick<Channel, 'waiting' | 'asking'>): boolean { return Boolean(channel.waiting) || Boolean(channel.asking); }

const waitingChannelCache = new WeakMap<Channel, Channel>();

/**
 * The channels as the sidebar and the Board show them: one with an agent that asks waits as if its lead had asked.
 * The same objects when nothing changes, so what draws them does not draw again.
 */
export function withAsking(channels: Channel[]): Channel[] {
  let changed = false;
  const out: Channel[] = [];
  for (const channel of channels) {
    if (channel.waiting || channel.pausedUntil || !needsYou(channel)) {
      out.push(channel);
      continue;
    }
    changed = true;
    let derived = waitingChannelCache.get(channel);
    if (!derived) {
      derived = {...channel, waiting: 'question' as const};
      waitingChannelCache.set(channel, derived);
    }
    out.push(derived);
  }
  return changed ? out : channels;
}

/** The task a worker is on now, if any: its newest one that is working, waiting or paused. */
export function openTaskOf(tasks: Task[] | undefined, handle: string): Task | null {
  let found: Task | null = null;
  if (!tasks) return null;
  for (const task of tasks) {
    if (task.handle !== handle) continue;
    if (task.status !== 'working' && task.status !== 'waiting' && task.status !== 'paused') continue;
    if (!found || byNumber(task, found) > 0) found = task;
  }
  return found;
}

/** The run a task's thread and its agents' logs are kept under. */
export function taskRun(taskId: string): string { return `task-${taskId}`; }

function firstMessageAfter(own: Message[], after: number): number {
  let lo = 0;
  let hi = own.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    const item = own.at(mid);
    if (item && item.seq > after) hi = mid; else lo = mid + 1;
  }
  return lo;
}

/**
 * An agent's steps in a task, by the message of its that they led to: a step goes with the first message `handle`
 * wrote after the turn it was in began. `rest` is what it has done since its last message: the turn it is in now.
 */
export function stepsByMessage(thread: Message[], handle: string, steps: Step[]): {byMessage: Record<string, Step[]>; rest: Step[]} {
  const own = thread.filter(m => m.from === handle);
  const byMessage: Record<string, Step[]> = {};
  const rest: Step[] = [];
  let ownIdx = 0;
  let prevAfter = -Infinity;
  for (const step of steps) {
    if (step.handle !== handle) continue;
    if (!own.length) {
      rest.push(step);
      continue;
    }
    if (step.after < prevAfter) ownIdx = firstMessageAfter(own, step.after);
    else while (ownIdx < own.length && (own.at(ownIdx)?.seq ?? Infinity) <= step.after) ownIdx++;
    prevAfter = step.after;
    const target = own.at(ownIdx);
    if (target) (byMessage[target.id] ??= []).push(step); else rest.push(step);
  }
  return {byMessage, rest};
}

export function workingWho(busy: string[]): {text: string; handle: string | null} {
  return busy.includes('lead') || !busy.length ? {text: 'Lead', handle: 'lead'} : {text: 'Team', handle: null};
}

/** The most a project's Notes hold: the engine takes no more. */
export const NOTES_MOST = 20_000;
/** Past this many characters the Notes say how many they hold. */
const NOTES_COUNTED = 18_000;

/** What the foot of the Notes says of their length: nothing until they are near the most they hold. */
export function notesCount(notes: string): string | null {
  return notes.length > NOTES_COUNTED ? `${notes.length.toLocaleString('en-US')} / ${NOTES_MOST.toLocaleString('en-US')}` : null;
}
