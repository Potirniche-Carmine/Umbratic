import type {Channel, Message, Step, Task, TaskStatus} from './protocol';
import {roleLabel} from './team';

/** Tasks in the order they were started: by their number in the channel. */
function byNumber(a: Task, b: Task): number {
  return (Number(a.id) || 0) - (Number(b.id) || 0) || a.createdAt - b.createdAt;
}

/**
 * Which message of the main chat each task's row hangs under, by message id: the lead's message whose `seq` is the
 * task's `rootSeq`; failing that, the newest lead message at or before it; failing that (the lead has said nothing
 * yet), the newest message of the chat. `main` is the main chat, oldest first.
 */
export function placeTasks(main: Message[], tasks: Task[]): Record<string, Task[]> {
  const out: Record<string, Task[]> = {};
  if (!tasks.length || !main.length) return out;
  const leads = main.filter(message => message.from === 'lead');
  const newest = main[main.length - 1];
  for (const task of [...tasks].sort(byNumber)) {
    let anchor: Message | undefined;
    for (const message of leads) {
      if (message.seq > task.rootSeq) break;
      anchor = message;
    }
    const id = (anchor ?? newest).id;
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

const WORDS: Record<TaskStatus, string> = {working: 'Working', waiting: 'Waiting', done: 'Done', failed: 'Failed', stopped: 'Stopped'};

/** A task's status in one word, as its row and its thread say it. */
export function statusWord(status: TaskStatus): string {
  return WORDS[status] ?? status;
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

/** Whether a task waits on the person. */
export function taskNeedsYou(task: Pick<Task, 'status'>): boolean {
  return task.status === 'waiting';
}

/** Whether a channel waits on the person: its lead asked, its run stopped, or one of its tasks waits. */
export function needsYou(channel: Pick<Channel, 'waiting'>, tasks: Task[] | undefined): boolean {
  return !!channel.waiting || !!tasks?.some(taskNeedsYou);
}

/**
 * The channels as the sidebar and Home show them: one with a task waiting on the person waits as if its lead had asked.
 * The same objects when nothing changes, so what draws them does not draw again.
 */
export function withWaitingTasks(channels: Channel[], tasksById: Record<string, Task[]>): Channel[] {
  let changed = false;
  const out = channels.map(channel => {
    if (channel.waiting || !needsYou(channel, tasksById[channel.id])) return channel;
    changed = true;
    return {...channel, waiting: 'question' as const};
  });
  return changed ? out : channels;
}

/** The task a worker is on now, if any: its newest one that is working or waiting. */
export function openTaskOf(tasks: Task[] | undefined, handle: string): Task | null {
  let found: Task | null = null;
  for (const task of tasks ?? []) {
    if (task.handle !== handle || (task.status !== 'working' && task.status !== 'waiting')) continue;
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
  const own = thread.filter(message => message.from === handle);
  const byMessage: Record<string, Step[]> = {};
  const rest: Step[] = [];
  for (const step of steps) {
    if (step.handle !== handle) continue;
    const message = own.find(item => item.seq > step.after);
    if (message) (byMessage[message.id] ??= []).push(step);
    else rest.push(step);
  }
  return {byMessage, rest};
}

/**
 * Who the working line at the foot of a channel names: the lead while it is at work, else the one agent at work, else
 * how many are. `handle` is who it opens, when it names one.
 */
export function workingWho(busy: string[]): {text: string; handle: string | null} {
  if (busy.includes('lead') || !busy.length) return {text: 'Lead', handle: 'lead'};
  if (busy.length === 1) return {text: roleLabel(busy[0]), handle: busy[0]};
  return {text: `${busy.length} at work`, handle: null};
}

/** The most a channel's Notes hold: `channels.setNotes` takes no more. */
export const NOTES_MOST = 8000;
/** Past this many characters the Notes say how many they hold. */
const NOTES_COUNTED = 7000;

/** What the foot of the Notes says of their length: nothing until they are near the most they hold. */
export function notesCount(notes: string): string | null {
  const length = notes.length;
  return length > NOTES_COUNTED ? `${length.toLocaleString('en-US')} / ${NOTES_MOST.toLocaleString('en-US')}` : null;
}
