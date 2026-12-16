import {formatDiffSummary} from './landing';
import type {Automation, Channel, Task, TaskLanding} from './protocol';
import {byNextRun, nextRunWords} from './schedules';
import {taskStatusLabel} from './tasks';

/** How long a task that is over stays on the Board, and the most of them it shows. */
export const DONE_DAYS = 7;
export const DONE_MOST = 30;

/** A card on the Board: a task, a channel whose lead asked the person something, or an automation. `at` is what its
 * time says: for an automation, when it runs next. */
export type BoardCard =
  | {kind: 'task'; key: string; task: Task; at: number}
  | {kind: 'question'; key: string; channel: Channel; at: number}
  | {kind: 'automation'; key: string; automation: Automation; at: number};

/** The Board's columns, in order. Scheduled work, when there is some, goes after Working. */
export type BoardColumnId = 'needs' | 'working' | 'scheduled' | 'done';
export type BoardColumn = {id: BoardColumnId; title: string; cards: BoardCard[]};

const TITLES: Record<BoardColumnId, string> = {needs: 'Needs you', working: 'Working', scheduled: 'Scheduled', done: 'Done'};

/** A task waits on the person: its worker asked, or git would not take its changes. */
export function taskNeedsPerson(task: Pick<Task, 'status' | 'landing'>): boolean {
  return task.status === 'waiting' || task.landing?.status === 'blocked';
}

/**
 * The Board's columns from every channel's tasks the interface knows and the channels as the engine says they are:
 * what needs the person (newest first, a lead's question as a card of its own), what is at work (newest first), and
 * what is over in the last `DONE_DAYS` days (newest first, at most `DONE_MOST`). Tasks of a channel that is gone, and
 * DMs, are left out. With automations, they are Scheduled, after Working: the soonest first, the paused ones last.
 */
const newest = (a: BoardCard, b: BoardCard) => b.at - a.at;

export function boardColumns(tasksById: Record<string, Task[] | undefined>, channels: Channel[], now = Date.now(), automations: Automation[] = []): BoardColumn[] {
  const live = new Set<string>();
  const needs: BoardCard[] = [];
  const working: BoardCard[] = [];
  const done: BoardCard[] = [];
  for (let i = 0; i < channels.length; i++) {
    const channel = channels[i];
    if (channel.kind !== 'channel') continue;
    live.add(channel.id);
    if (channel.waiting === 'question') {
      needs.push({kind: 'question', key: `${channel.id}/question`, channel, at: channel.repliedAt ?? channel.createdAt});
    }
  }
  const since = now - DONE_DAYS * 24 * 60 * 60 * 1000;
  for (const channelId in tasksById) {
    if (!live.has(channelId)) continue;
    const tasks = tasksById[channelId];
    if (!tasks || !tasks.length) continue;
    for (let i = 0; i < tasks.length; i++) {
      const task = tasks[i];
      if (task.status === 'waiting' || task.landing?.status === 'blocked') {
        needs.push({kind: 'task', key: `${task.channelId}/${task.id}`, task, at: task.updatedAt});
      } else if (task.status === 'working' || task.status === 'paused') {
        working.push({kind: 'task', key: `${task.channelId}/${task.id}`, task, at: task.createdAt});
      } else if (task.updatedAt >= since) {
        done.push({kind: 'task', key: `${task.channelId}/${task.id}`, task, at: task.updatedAt});
      }
    }
  }
  const liveAutos = automations.length ? automations.filter(automation => live.has(automation.channelId)) : [];
  const scheduled: BoardCard[] = liveAutos.length
    ? byNextRun(liveAutos).map(automation => ({kind: 'automation', key: `automation/${automation.id}`, automation, at: automation.nextRun}))
    : [];
  needs.sort(newest);
  working.sort(newest);
  done.sort(newest);
  const cols: BoardColumn[] = [
    {id: 'needs', title: TITLES.needs, cards: needs},
    {id: 'working', title: TITLES.working, cards: working},
  ];
  if (scheduled.length) cols.push({id: 'scheduled', title: TITLES.scheduled, cards: scheduled});
  cols.push({id: 'done', title: TITLES.done, cards: done.length > DONE_MOST ? done.slice(0, DONE_MOST) : done});
  return cols;
}

/** A column's header: "Needs you · 2", or its title alone while it is empty. */
export function columnHeader(column: Pick<BoardColumn, 'title' | 'cards'>): string {
  return column.cards.length ? `${column.title} · ${column.cards.length}` : column.title;
}

/** What a task's card says of where it stands, in the words its row in the chat uses: "Paused until 3:40 PM". */
export function cardStatus(card: BoardCard, now = Date.now()): string {
  if (card.kind === 'automation') return nextRunWords(card.automation, now);
  return card.kind === 'question' ? 'Question' : taskStatusLabel(card.task, now);
}

/** What a card's title is: the task's, the line of the lead's question that asks, or the automation's. */
export function cardTitle(card: BoardCard): string {
  if (card.kind === 'automation') return card.automation.title;
  return card.kind === 'question' ? card.channel.question || 'Question' : card.task.title;
}

/** What a landed task's card says it changed: "3 files · +17 −2", and "Not applied · …" while git would not take it. */
export function cardChanges(landing: TaskLanding | null): string | null {
  if (!landing) return null;
  const counts = formatDiffSummary(landing.filesChanged, landing.insertions, landing.deletions);
  return landing.status === 'blocked' ? `Not applied · ${counts}` : counts;
}

/** Tasks the Board was sent, put in with those the interface knows of each channel. */
export function mergeTasks(known: Record<string, Task[]>, heard: Task[]): Record<string, Task[]> {
  if (!heard.length) return known;
  const byChannel = new Map<string, Task[]>();
  for (let i = 0; i < heard.length; i++) {
    const task = heard[i];
    let group = byChannel.get(task.channelId);
    if (!group) { group = []; byChannel.set(task.channelId, group); }
    group.push(task);
  }
  const out: Record<string, Task[]> = {...known};
  for (const [channelId, incoming] of byChannel) {
    const prev = known[channelId];
    if (!prev || !prev.length) {
      out[channelId] = incoming;
      continue;
    }
    const next = prev.slice();
    const indexById = new Map<string, number>();
    for (let i = 0; i < next.length; i++) indexById.set(next[i].id, i);
    for (let i = 0; i < incoming.length; i++) {
      const task = incoming[i];
      const at = indexById.get(task.id);
      if (at !== undefined) next[at] = task;
      else {
        indexById.set(task.id, next.length);
        next.push(task);
      }
    }
    out[channelId] = next;
  }
  return out;
}
