import {askLine} from './asking';
import type {Channel, Message, Task, TaskStatus} from './protocol';
import {automationRun} from './schedules';

/** A system notification: what it says, and the channel or task a click on it opens. */
export type Notice = {title: string; body: string; channelId: string; taskId?: string};

const BODY_LIMIT = 200;
/** How many notices are remembered as told: Umbratic can run for weeks. */
const REMEMBERED = 500;

const TASK_TITLES: Partial<Record<TaskStatus, string>> = {waiting: 'Task waiting', done: 'Task done', failed: 'Task failed'};

function clip(text: string): string {
  const line = text.trim().replace(/\s+/g, ' ');
  return line.length > BODY_LIMIT ? `${line.slice(0, BODY_LIMIT - 1)}…` : line;
}

/**
 * Turns what the engine says into system notifications, each one once: a lead's question to the person, what an agent
 * asks before it uses a tool, a task that
 * waits, is done or failed, and what an automation posts. An archived chat's question says nothing. What a snapshot or the Board already shows is taken as
 * known and says nothing. `quiet(channelId)` is true while the person is looking at that channel.
 */
export function createNotifier(send: (notice: Notice) => void, quiet: (channelId: string) => boolean) {
  const channels = new Map<string, Pick<Channel, 'name' | 'waiting' | 'repliedAt' | 'asking'>>();
  const tasks = new Map<string, TaskStatus>();
  const sent = new Set<string>();
  const taskKey = (task: Pick<Task, 'channelId' | 'id'>) => `${task.channelId}/${task.id}`;
  const name = (channelId: string) => channels.get(channelId)?.name ?? '';

  function tell(key: string, notice: Notice) {
    if (sent.has(key)) return;
    sent.add(key);
    if (sent.size > REMEMBERED) sent.delete(sent.values().next().value as string);
    if (!quiet(notice.channelId)) send(notice);
  }

  return {
    /** Every channel as a snapshot has it, known from now on. */
    seedChannels(list: Channel[]) {
      for (const item of list) channels.set(item.id, item);
    },
    /** Tasks as the Board has them, known from now on. */
    seedTasks(list: Task[]) {
      for (const task of list) tasks.set(taskKey(task), task.status);
    },
    channel(next: Channel) {
      const before = channels.get(next.id);
      channels.set(next.id, next);
      if (before && !next.archived && next.asking && before.asking?.id !== next.asking.id) {
        tell(`asking/${next.id}/${next.asking.id}`, {title: next.name, body: clip(askLine(next.asking)), channelId: next.id});
      }
      if (!before || next.archived || next.waiting !== 'question' || before.waiting === 'question') return;
      tell(`question/${next.id}/${next.repliedAt ?? ''}`, {title: next.name, body: clip(next.question ?? ''), channelId: next.id});
    },
    task(next: Task) {
      const key = taskKey(next);
      const before = tasks.get(key);
      tasks.set(key, next.status);
      const title = TASK_TITLES[next.status];
      if (before === undefined || before === next.status || !title) return;
      const where = name(next.channelId);
      tell(`task/${key}/${next.status}/${next.updatedAt}`, {
        title: where ? `${where}: ${title}` : title, body: clip(next.title), channelId: next.channelId, taskId: next.id,
      });
    },
    message(message: Message) {
      const run = message.main ? automationRun(message) : null;
      if (!run) return;
      const where = name(message.channelId);
      tell(`message/${message.id}`, {title: where ? `${where}: ${run.title}` : run.title, body: clip(run.prompt), channelId: message.channelId});
    },
  };
}

export type Notifier = ReturnType<typeof createNotifier>;
