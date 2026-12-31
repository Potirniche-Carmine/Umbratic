import {askLine} from './asking';
import type {Channel, Message, Task, TaskStatus} from './protocol';
import {automationRun} from './schedules';

/** What a notice is about, each with its own switch in Settings: a question to the person, a task, a finished reply (on the
 * phone) or an automation's post. */
export type NoticeKind = 'questions' | 'tasks' | 'replies' | 'automations';

/** A system notification: what it says, what it is about, and the channel or task a click on it opens. */
export type Notice = {kind: NoticeKind; title: string; body: string; channelId: string; taskId?: string};

/** Which notices are shown, and with the system's sound: the desktop's Settings › Notifications, or the
 * phone's own. A kind not named is not shown. */
export type NoticeChoice = Partial<Record<NoticeKind, boolean>> & {sound?: boolean};

let chosen: NoticeChoice = {questions: true, tasks: true, automations: true, sound: true};

/** Sets which notices this window shows, whichever computer is on screen. */
export function chooseNotices(next: NoticeChoice) {
  chosen = next;
}

/** Whether a notice of this kind is shown, and whether it plays a sound: null when it is not shown. */
export function noticeShown(kind: NoticeKind): {sound: boolean} | null {
  return chosen[kind] ? {sound: chosen.sound !== false} : null;
}

const BODY_LIMIT = 200;
/** How many notices are remembered as told: Umbratic can run for weeks. */
const REMEMBERED = 500;

const TASK_TITLES: Partial<Record<TaskStatus, string>> = {waiting: 'Task waiting', done: 'Task done', failed: 'Task failed'};

/** Prefixes a notification title with its remote environment's name when one is given. */
export function formatNoticeTitle(title: string, environmentName?: string): string {
  const env = environmentName?.trim();
  const base = title.trim();
  if (!env) return base;
  return base ? `${env} · ${base}` : env;
}

function clip(text: string): string {
  const line = text.trim().replace(/\s+/g, ' ');
  return line.length > BODY_LIMIT ? `${line.slice(0, BODY_LIMIT - 1)}…` : line;
}

/**
 * Turns what the engine says into system notifications, each one once: a lead's question to the person, a usage
 * limit that reset while the chat waits for the person to continue it, what an agent
 * asks before it uses a tool, a task that
 * waits, is done or failed, a run that ended with a reply, and what an automation posts. An archived chat says nothing. What a snapshot or the Board already shows is taken as
 * known and says nothing. `quiet(channelId)` is true while the person is looking at that channel.
 */
export function createNotifier(send: (notice: Notice) => void, quiet: (channelId: string) => boolean) {
  const channels = new Map<string, Pick<Channel, 'name' | 'waiting' | 'repliedAt' | 'asking' | 'working'>>();
  /** The last thing an agent said in each channel's main chat: what a finished reply says. */
  const said = new Map<string, string>();
  const tasks = new Map<string, TaskStatus>();
  const sent = new Set<string>();
  const taskKey = (task: Pick<Task, 'channelId' | 'id'>) => `${task.channelId}/${task.id}`;
  const name = (channelId: string) => channels.get(channelId)?.name ?? '';
  const cap = (items: Set<string> | Map<string, string>) => {
    const oldest = items.size > REMEMBERED ? items.keys().next().value : undefined;
    if (oldest !== undefined) items.delete(oldest);
  };

  function tell(key: string, notice: Notice) {
    if (sent.has(key)) return;
    sent.add(key);
    cap(sent);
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
      if (!before || next.archived) return;
      if (next.asking && before.asking?.id !== next.asking.id) {
        tell(`asking/${next.id}/${next.asking.id}`, {kind: 'questions', title: next.name, body: clip(askLine(next.asking)), channelId: next.id});
      }
      // A run that ended without asking or failing: its last words.
      const words = said.get(next.id);
      if (before.working && !next.working && !next.waiting && !next.asking && words) {
        said.delete(next.id);
        tell(`reply/${next.id}/${next.repliedAt ?? ''}`, {kind: 'replies', title: next.name, body: clip(words), channelId: next.id});
      }
      if (next.waiting === 'limit' && before.waiting !== 'limit') {
        tell(`limit/${next.id}/${next.pausedUntil ?? Date.now()}`, {kind: 'questions', title: next.name, body: 'Limit reset', channelId: next.id});
      }
      if (next.waiting !== 'question' || before.waiting === 'question') return;
      tell(`question/${next.id}/${next.repliedAt ?? ''}`, {kind: 'questions', title: next.name, body: clip(next.question ?? ''), channelId: next.id});
    },
    task(next: Task) {
      const key = taskKey(next);
      const before = tasks.get(key);
      tasks.set(key, next.status);
      const title = TASK_TITLES[next.status];
      if (before === undefined || before === next.status || !title) return;
      const where = name(next.channelId);
      tell(`task/${key}/${next.status}/${next.updatedAt}`, {
        kind: 'tasks', title: where ? `${where}: ${title}` : title, body: clip(next.title), channelId: next.channelId, taskId: next.id,
      });
    },
    message(message: Message) {
      if (message.main && message.kind === 'message' && message.author && !message.thread && message.body.trim()) {
        said.set(message.channelId, message.body);
        cap(said);
      }
      const run = message.main ? automationRun(message) : null;
      if (!run) return;
      const where = name(message.channelId);
      tell(`message/${message.id}`, {kind: 'automations', title: where ? `${where}: ${run.title}` : run.title, body: clip(run.prompt), channelId: message.channelId});
    },
  };
}

export type Notifier = ReturnType<typeof createNotifier>;
