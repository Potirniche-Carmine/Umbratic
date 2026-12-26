import type {Channel, Message, Provider, ProviderId, Step, Task, TaskStatus} from './protocol';
import {roleLabel} from './team';

/** Tasks in the order they were started: by their number in the channel. */
function byNumber(a: Task, b: Task): number {
  return (Number(a.id) || 0) - (Number(b.id) || 0) || a.createdAt - b.createdAt;
}

/**
 * Which message of the main chat each task's row hangs under, by message id: the lead's message whose `seq` is the
 * task's `rootSeq`; failing that, the newest lead message at or before it; failing that (the lead has said nothing
 * yet, or that message is not loaded), the message the task was started after, so that it stays there. `main` is the
 * main chat, oldest first. Only a task still under way, or one whose changes wait on the person, has a row: once the
 * lead is done with it, it has none.
 */
export function placeTasks(main: Message[], all: Task[]): Record<string, Task[]> {
  const out: Record<string, Task[]> = {};
  if (!all.length || !main.length) return out;
  const tasks = all.filter(task => taskOpen(task) || taskNeedsYou(task));
  if (!tasks.length) return out;
  const leads: Message[] = [];
  for (let i = 0; i < main.length; i++) {
    if (main[i].from === 'lead') leads.push(main[i]);
  }
  let sorted = true;
  for (let i = 1; i < tasks.length; i++) {
    if (byNumber(tasks[i - 1], tasks[i]) > 0) { sorted = false; break; }
  }
  const ordered = sorted ? tasks : [...tasks].sort(byNumber);
  const leadCount = leads.length;
  for (let i = 0; i < ordered.length; i++) {
    const task = ordered[i];
    let anchor: Message | undefined;
    if (leadCount > 0) {
      let lo = 0;
      let hi = leadCount - 1;
      let best = -1;
      while (lo <= hi) {
        const mid = (lo + hi) >>> 1;
        if (leads[mid].seq <= task.rootSeq) {
          best = mid;
          lo = mid + 1;
        } else {
          hi = mid - 1;
        }
      }
      if (best >= 0) anchor = leads[best];
    }
    const id = (anchor ?? main.reduce((under, message) => (message.at <= task.createdAt ? message : under), main[0])).id;
    (out[id] ??= []).push(task);
  }
  return out;
}

/** A task's thread, oldest first: the lead's prompt, the reports, the reviews, the lead's messages and the person's. */
export function taskThread(messages: Message[], taskId: string): Message[] {
  const out = messages.filter(message => message.thread === taskId);
  for (let i = 1; i < out.length; i++) if (out[i].seq < out[i - 1].seq) return out.sort((a, b) => a.seq - b.seq);
  return out;
}

const WORDS: Record<TaskStatus, string> = {
  working: 'Working',
  waiting: 'Waiting',
  done: 'Done',
  failed: 'Failed',
  stopped: 'Stopped',
  paused: 'Paused',
  queued: 'Queued',
  reviewing: 'Reviewing',
};

/** A task's status in one word, as its row and its thread say it. */
export function statusWord(status: TaskStatus): string {
  return WORDS[status] ?? status;
}

const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

/** A time of day as a clock says it, "3:40 PM", with its weekday first when it is not today: "Tuesday 9:05 AM". */
export function clockTime(ms: number, now = Date.now()): string {
  const at = new Date(ms);
  const hours = at.getHours();
  const time = `${hours % 12 || 12}:${String(at.getMinutes()).padStart(2, '0')} ${hours < 12 ? 'AM' : 'PM'}`;
  return new Date(now).toDateString() === at.toDateString() ? time : `${DAYS[at.getDay()]} ${time}`;
}

/** "Paused until 3:40 PM", or "Limit reset" once that time has passed. */
export function pausedUntil(until: number, now = Date.now()): string {
  return until <= now ? 'Limit reset' : `Paused until ${clockTime(until, now)}`;
}

/** What a task's row and its thread say of where it stands: "Paused until 3:40 PM" for one paused at a usage limit, or
 * "Waiting on lead" when it waits for the lead rather than the person. */
export function taskStatusLabel(task: Pick<Task, 'status' | 'resumesAt' | 'landing'>, now = Date.now()): string {
  if (task.status === 'paused' && task.resumesAt) return pausedUntil(task.resumesAt, now);
  if (task.status === 'waiting' && task.landing?.status !== 'blocked') return 'Waiting on lead';
  return statusWord(task.status);
}

/** CLI names joined as a sentence says them: "Claude Code", "Claude Code and Codex", "Claude Code, Codex and Grok". */
function names(ids: ProviderId[], providers: Pick<Provider, 'id' | 'name'>[]): string {
  const all = ids.map(id => providers.find(provider => provider.id === id)?.name ?? id);
  return all.length > 1 ? `${all.slice(0, -1).join(', ')} and ${all[all.length - 1]}` : all.join('');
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

/** The next message to offer the person in the empty message box of a chat, once its agents are done and wait for
 * nothing but a message. */
export function suggestedReply(channel: Pick<Channel, 'suggestion' | 'working' | 'pausedUntil' | 'asking' | 'waiting'>, on: boolean): string | null {
  if (!on || !channel.suggestion || channel.working || channel.pausedUntil || channel.asking) return null;
  return channel.waiting === 'limit' || channel.waiting === 'stopped' ? null : channel.suggestion;
}

/** A `moved` message as its thread says it: "Moved to Codex: Claude Code is at its limit until 3:40 PM." */
export function movedLine(body: string, providers: Pick<Provider, 'id' | 'name'>[], now = Date.now()): string {
  let moved: {from?: ProviderId; to?: ProviderId; until?: number | null} = {};
  try { moved = JSON.parse(body) ?? {}; } catch { /* an unreadable body reads as a move with no names */ }
  const to = moved.to ? names([moved.to], providers) : 'another CLI';
  const from = moved.from ? names([moved.from], providers) : 'Its CLI';
  return `Moved to ${to}: ${from} is at its limit${moved.until ? ` until ${clockTime(moved.until, now)}` : ''}.`;
}

/** "Task 3". */
export function taskName(task: Pick<Task, 'id'>): string {
  return `Task ${task.id}`;
}

/** "1 reply", "3 replies". */
export function repliesLabel(count: number): string {
  return count === 1 ? '1 reply' : `${count} replies`;
}

/** It still takes replies: one that is done or stopped is over. */
export function taskOpen(task: Pick<Task, 'status'>): boolean {
  return task.status !== 'done' && task.status !== 'stopped';
}

/** What the thread's message box says: whom a reply goes to, or that the task is over. */
export function replyPlaceholder(task: Pick<Task, 'status' | 'handle'>): string {
  return taskOpen(task) ? `Reply to ${roleLabel(task.handle)}…` : 'This task is over';
}

/** Whether a task waits on the person: git would not take its changes. */
export function taskNeedsYou(task: Pick<Task, 'status' | 'landing'>): boolean {
  return task.landing?.status === 'blocked';
}

/** Whether a channel waits on the person: its lead asked, its run stopped, one of its tasks waits, or an agent asks
 * before it uses a tool. */
export function needsYou(channel: Pick<Channel, 'waiting' | 'asking'>, tasks: Task[] | undefined): boolean {
  return !!channel.waiting || !!channel.asking || !!tasks?.some(taskNeedsYou);
}

const waitingChannelCache = new WeakMap<Channel, Channel>();

/**
 * The channels as the sidebar and the Board show them: one with a task waiting on the person waits as if its lead had asked.
 * The same objects when nothing changes, so what draws them does not draw again.
 */
export function withWaitingTasks(channels: Channel[], tasksById: Record<string, Task[]>): Channel[] {
  let changed = false;
  const out = channels.map(channel => {
    if (channel.waiting || channel.pausedUntil || !needsYou(channel, tasksById[channel.id])) return channel;
    changed = true;
    let derived = waitingChannelCache.get(channel);
    if (!derived) {
      derived = {...channel, waiting: 'question' as const};
      waitingChannelCache.set(channel, derived);
    }
    return derived;
  });
  return changed ? out : channels;
}

/** The task a worker is on now, if any: its newest one that is working, waiting or paused. */
export function openTaskOf(tasks: Task[] | undefined, handle: string): Task | null {
  let found: Task | null = null;
  if (!tasks) return null;
  for (let i = 0; i < tasks.length; i++) {
    const task = tasks[i];
    if (task.handle !== handle) continue;
    const s = task.status;
    if (s !== 'working' && s !== 'waiting' && s !== 'paused') continue;
    if (!found || byNumber(task, found) > 0) found = task;
  }
  return found;
}

/** The run a task's thread and its agents' logs are kept under. */
export function taskRun(taskId: string): string {
  return `task-${taskId}`;
}

/**
 * An agent's steps in a task, by the message of its that they led to: a step goes with the first message `handle`
 * wrote after the turn it was in began. `rest` is what it has done since its last message: the turn it is in now.
 */
export function stepsByMessage(thread: Message[], handle: string, steps: Step[]): {byMessage: Record<string, Step[]>; rest: Step[]} {
  const own: Message[] = [];
  for (let i = 0; i < thread.length; i++) {
    if (thread[i].from === handle) own.push(thread[i]);
  }
  const byMessage: Record<string, Step[]> = {};
  const rest: Step[] = [];
  const ownLen = own.length;
  let ownIdx = 0;
  let prevAfter = -Infinity;
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i];
    if (step.handle !== handle) continue;
    if (ownLen === 0) {
      rest.push(step);
      continue;
    }
    if (step.after < prevAfter) {
      // Non-monotonic fallback: binary search first own message with seq > step.after.
      let lo = 0;
      let hi = ownLen;
      while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (own[mid].seq > step.after) hi = mid;
        else lo = mid + 1;
      }
      ownIdx = lo;
    } else {
      while (ownIdx < ownLen && own[ownIdx].seq <= step.after) ownIdx++;
    }
    prevAfter = step.after;
    if (ownIdx < ownLen) (byMessage[own[ownIdx].id] ??= []).push(step);
    else rest.push(step);
  }
  return {byMessage, rest};
}

/**
 * Who the working line at the foot of a channel names: the lead while it is at work, else only its team. `handle` is
 * who it opens, when it names one.
 */
export function workingWho(busy: string[]): {text: string; handle: string | null} {
  if (busy.includes('lead') || !busy.length) return {text: 'Lead', handle: 'lead'};
  return {text: 'Team', handle: null};
}

/** The most a project's Notes hold: the engine takes no more. */
export const NOTES_MOST = 20_000;
/** Past this many characters the Notes say how many they hold. */
const NOTES_COUNTED = 18_000;

/** What the foot of the Notes says of their length: nothing until they are near the most they hold. */
export function notesCount(notes: string): string | null {
  const length = notes.length;
  return length > NOTES_COUNTED ? `${length.toLocaleString('en-US')} / ${NOTES_MOST.toLocaleString('en-US')}` : null;
}
