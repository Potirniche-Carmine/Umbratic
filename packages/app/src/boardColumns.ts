import {appVerb} from './asking';
import {lastAt} from './projects';
import type {Automation, Channel, Task, TaskLanding} from './protocol';
import {byNextRun, nextRunWords} from './schedules';
import {pausedUntil, taskStatusLabel} from './tasks';

/** How far back Done goes, in hours, as chosen over the lanes, and the most cards it shows. */
export const DONE_HOURS = [{id: 12, label: '12 hours'}, {id: 24, label: '24 hours'}, {id: 168, label: '7 days'}];
export const DONE_MOST = 30;

const WAITS = {question: 'Question', stopped: 'Stopped', limit: 'Limit reset'};

/** A card on the Board: a task, a chat whose lead asked the person something or waits for them to continue it after a
 * usage limit, a direct chat, or an automation. `at` is what its time says: for an automation, when it runs next. */
export type BoardCard =
  | {kind: 'task'; key: string; task: Task; at: number}
  | {kind: 'question'; key: string; channel: Channel; at: number}
  | {kind: 'chat'; key: string; channel: Channel; at: number}
  | {kind: 'automation'; key: string; automation: Automation; at: number};

/** The Board's columns, in order. Scheduled work goes after Working. */
export type BoardColumnId = 'needs' | 'working' | 'scheduled' | 'done';
export type BoardColumn = {id: BoardColumnId; title: string; cards: BoardCard[]};

const TITLES: Record<BoardColumnId, string> = {needs: 'Needs you', working: 'Working', scheduled: 'Scheduled', done: 'Done'};

/** A task waits on the person when git would not take its changes. */
export function taskNeedsPerson(task: Pick<Task, 'status' | 'landing'>): boolean {
  return task.landing?.status === 'blocked';
}

const newest = (a: BoardCard, b: BoardCard) => b.at - a.at;

/**
 * The Board's columns from every chat's tasks the interface knows and the chats as the engine says they are:
 * what needs the person (newest first, a lead's question as a card of its own), what is at work (newest first), the
 * automations (Scheduled, after Working, empty or not: the soonest first, the paused ones last), and what is over in
 * the last `hours` (newest first, at most `DONE_MOST`). A direct chat is a card of its own: in Needs you while it
 * waits on the person, in Working while it works or is paused at a limit, else in Done once its model has replied in
 * those hours. Archived chats of either kind are left out. Tasks of a chat that is gone, and of direct chats, are left
 * out. Without `workers` a worker's task has a card only while it needs the person.
 */
export function boardColumns(tasksById: Record<string, Task[] | undefined>, channels: Channel[], now = Date.now(), automations: Automation[] = [], workers = true, hours = 168): BoardColumn[] {
  const live = new Set<string>();
  const needs: BoardCard[] = [];
  const working: BoardCard[] = [];
  const done: BoardCard[] = [];
  const since = now - hours * 60 * 60 * 1000;
  for (let i = 0; i < channels.length; i++) {
    const channel = channels[i];
    if (channel.archived) continue;
    if (channel.kind === 'dm') {
      const key = `${channel.id}/chat`;
      if (channel.waiting || channel.asking) needs.push({kind: 'chat', key, channel, at: lastAt(channel)});
      else if (channel.working || channel.pausedUntil) working.push({kind: 'chat', key, channel, at: lastAt(channel)});
      else if (channel.repliedAt !== null && channel.repliedAt >= since) done.push({kind: 'chat', key, channel, at: channel.repliedAt});
      continue;
    }
    live.add(channel.id);
    if (channel.waiting === 'question' || channel.waiting === 'limit' || channel.asking) {
      needs.push({kind: 'question', key: `${channel.id}/question`, channel, at: lastAt(channel)});
    }
  }
  for (const channelId in tasksById) {
    if (!live.has(channelId)) continue;
    const tasks = tasksById[channelId];
    if (!tasks || !tasks.length) continue;
    for (let i = 0; i < tasks.length; i++) {
      const task = tasks[i];
      if (task.landing?.status === 'blocked') {
        needs.push({kind: 'task', key: `${task.channelId}/${task.id}`, task, at: task.updatedAt});
      } else if (!workers) {
        continue;
      } else if (task.status === 'working' || task.status === 'waiting' || task.status === 'paused' || task.status === 'queued' || task.status === 'reviewing') {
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
  return [
    {id: 'needs', title: TITLES.needs, cards: needs},
    {id: 'working', title: TITLES.working, cards: working},
    {id: 'scheduled', title: TITLES.scheduled, cards: scheduled},
    {id: 'done', title: TITLES.done, cards: done.length > DONE_MOST ? done.slice(0, DONE_MOST) : done},
  ];
}

/** A column's header: "Needs you · 2", or its title alone while it is empty. */
export function columnHeader(column: Pick<BoardColumn, 'title' | 'cards'>): string {
  return column.cards.length ? `${column.title} · ${column.cards.length}` : column.title;
}

/** What a card says of where it stands, in the words its row in the chat uses: "Paused until 3:40 PM". A chat in Done
 * says nothing. */
export function cardStatus(card: BoardCard, now = Date.now()): string {
  if (card.kind === 'automation') return nextRunWords(card.automation, now);
  if (card.kind === 'question') {
    const asking = card.channel.waiting !== 'question' ? card.channel.asking : null;
    if (asking && !asking.questions?.length) return 'Approval';
    return !asking && card.channel.waiting === 'limit' ? WAITS.limit : WAITS.question;
  }
  if (card.kind === 'task') return taskStatusLabel(card.task, now);
  const {channel} = card;
  if (channel.waiting) return WAITS[channel.waiting];
  if (channel.asking) return channel.asking.questions?.length ? 'Question' : 'Approval';
  if (channel.working) return 'Working';
  return channel.pausedUntil ? pausedUntil(channel.pausedUntil, now) : '';
}

/** What a card's title is: the task's, the line of the lead's question that asks, the automation's, or for a chat the
 * line its model asks while it does, else the chat's name. */
export function cardTitle(card: BoardCard): string {
  if (card.kind === 'automation') return card.automation.title;
  if (card.kind === 'task') return card.task.title;
  if (card.kind === 'chat') {
    return (card.channel.waiting === 'question' && card.channel.question)
      || card.channel.asking?.questions?.[0]?.question
      || card.channel.name;
  }
  if (card.channel.waiting === 'question' && card.channel.question) return card.channel.question;
  const asking = card.channel.asking;
  if (asking) return asking.questions?.[0]?.question || (asking.app && `${appVerb(asking) === 'use' ? 'Use' : 'Open'} ${asking.app.name}`) || asking.detail || asking.tool || 'Question';
  return card.channel.waiting === 'limit' ? card.channel.name : 'Question';
}

/** What a landed task's card says when git would not take its changes: "Not applied". */
export function cardChanges(landing: Pick<TaskLanding, 'status'> | null): string | null {
  return landing?.status === 'blocked' ? 'Not applied' : null;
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
