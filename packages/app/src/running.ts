// What is running in the open chat right now, for the small card over its messages: the subagents at work, the
// commands left running in the background and the tasks being worked on, each with when it started.
import type {Activity, Agent, BrowserSession, ComputerSession, Provider, Step, Task} from './protocol';
import {actOf} from './stretches';
import {agentModelName, authorModelName, authorModelSummary, roleLabel} from './team';

/** A browser: a live headless Playwright browser an agent currently has open. A computer: a live background app window
 * an agent is controlling. A subagent: one the engine runs (a DM's subagent, a channel's worker or reviewer), or a
 * sub-agent of a CLI's own. A command: one a CLI left running in the background. A task: one of the lead's tasks being
 * worked on, or a to-do a CLI has started and not finished. */
export type RunningKind = 'browser' | 'computer' | 'subagent' | 'command' | 'task';

/** One thing running: what it is called, the model it runs on when there is one, when it started, and what opens it,
 * when there is a place for it: a live browser preview (by session id), a live computer-use preview (by session id),
 * an agent's log (by handle), what a sub-agent of a CLI's own or a command in the background did (by the run and agent
 * whose log has its steps and the `call` that started it), or a task's thread (by id). */
export type Running = {
  key: string;
  kind: RunningKind;
  name: string;
  model?: string;
  /** Optional hover tooltip overriding the default `name` / `model` line. */
  tip?: string;
  at: number;
  open?: {browser: string} | {computer: string} | {handle: string; runId?: string; call?: string} | {task: string};
};

/** The rows the card shows collapsed at most: beyond that, a clickable row expands the rest. */
export const MOST_RUNNING = 4;

/** What the step that started a sub-agent reads when its CLI gave no description of it. */
const SUB_AGENT = 'Working with a sub-agent';

/** A text's first line, cut short. */
function firstLine(text: string, most = 80): string {
  const line = text.trim().split('\n')[0].trim();
  return line.length > most ? `${line.slice(0, most - 1).trimEnd()}…` : line;
}

/** What a sub-agent of a CLI's own is called: the few words its CLI described it with, else the start of what it was
 * asked. A command left in the background: what the agent called it, else the start of the command. */
export function subAgentName(call: Step): string {
  const body = call.body.trim();
  if (call.act === 'run') {
    // With no words of the agent's, the step reads "Running " and the start of the command.
    const start = body.replace(/^Running /, '').replace(/…$/, '');
    const unnamed = body.startsWith('Running ') && (!call.detail || call.detail.startsWith(start));
    return firstLine(unnamed ? call.detail ?? start : body) || 'Command';
  }
  return firstLine(body && body !== SUB_AGENT ? body : call.detail ?? '') || 'Sub-agent';
}

/**
 * The sub-agents of a CLI's own, the commands it left in the background and the to-dos still going in the steps of
 * one agent's turn under way, oldest first. A sub-agent or a command is going from the call that started it until the
 * step under that call that says it ended, and one started inside a sub-agent ends with it. A to-do is going from its
 * "Started task" until its "Completed task", and a sub-agent's to-dos end with that sub-agent. `key` tells the
 * agent's log apart from others'.
 */
export function cliRunning(steps: Step[], key = ''): Running[] {
  /** The sub-agent calls still going, by call. */
  const open = new Map<string, Step>();
  const done = new Set<string>();
  const end = (call: string) => {
    open.delete(call);
    done.add(call);
    for (const [inner, step] of [...open]) if (step.within === call) end(inner);
  };
  const todos = new Map<string, {step: Step; title: string; scope: string}>();
  for (const step of steps) {
    const scope = step.within ?? '';
    if (step.kind !== 'tool' || done.has(scope)) continue;
    const act = actOf({step});
    if ((act === 'agent' || act === 'run') && step.call) open.set(step.call, step);
    else if (act === 'agentDone') { if (scope) end(scope); }
    else if (act === 'taskStarted' || act === 'taskCompleted') {
      const title = step.body.replace(/^(Started|Completed) task\s*/, '').trim();
      if (!title) continue;
      const id = `${scope}\0${title}`;
      if (act === 'taskCompleted') todos.delete(id);
      else if (!todos.has(id)) todos.set(id, {step, title, scope});
    }
  }
  const out: Running[] = [];
  for (const [call, step] of open) {
    out.push({key: `${key}agent:${step.id}`, kind: step.act === 'run' ? 'command' : 'subagent', name: subAgentName(step), at: step.at,
      open: {handle: step.handle, runId: step.runId, call}});
  }
  for (const todo of todos.values()) {
    if (todo.scope && done.has(todo.scope)) continue;
    out.push({key: `${key}todo:${todo.step.id}`, kind: 'task', name: todo.title, at: todo.step.at});
  }
  return out;
}

/**
 * What a sub-agent of a CLI's own or a command in the background did, out of the steps of the agent that started it,
 * for a log of its own: the step that started it, which holds what it was asked or the command, then its steps (a
 * command's output), with those of a sub-agent it started under that one's call. `started` is that step, once it is among `steps` (a page of a long log may not reach back to it); the
 * sub-agent is `going` until a step under its call says it ended.
 */
export function subAgentSteps(steps: Step[], call: string): {steps: Step[]; started: Step | null; going: boolean} {
  const inside = new Set([call]);
  const out: Step[] = [];
  let started: Step | null = null;
  let going = true;
  for (const step of steps) {
    if (step.call === call) {
      started = step;
      // What it did stands on its own lines here, not folded under the step that started it.
      out.push({...step, call: null});
      continue;
    }
    if (!step.within || !inside.has(step.within)) continue;
    out.push(step);
    if (step.call) inside.add(step.call);
    if (step.within === call && step.act === 'agentDone') going = false;
  }
  return {steps: out, started, going};
}


/**
 * Keeps when each agent was first seen at work in a chat: the engine says who is at work, not since when. One no longer
 * at work is forgotten, so it starts again from now the next time. `seen` is changed in place.
 */
export function noteSeen(seen: Map<string, number>, activity: Record<string, Activity>, now: number): Map<string, number> {
  for (const handle of [...seen.keys()]) if (!activity[handle]?.working) seen.delete(handle);
  for (const item of Object.values(activity)) if (item.working && !seen.has(item.handle)) seen.set(item.handle, now);
  return seen;
}

/** A concise display string for a browser session's current page (host + path when possible). */
function browserWhere(session: BrowserSession): string {
  const url = session.url.trim();
  if (!url || url === 'about:blank') return session.title.trim();
  if (url.startsWith('data:')) return session.title.trim() || 'Page';
  return url.replace(/^https?:\/\//i, '').replace(/\/$/, '');
}

/**
 * Everything running in a chat, browsers first, then computer-use windows, subagents, commands, and tasks, each oldest
 * first. A live browser or computer window opens its preview popup; agents at work other than the lead (a DM's
 * subagents; a channel's workers and reviewer) open their log; a channel's tasks being worked on open their thread; and
 * the sub-agents, commands and to-dos in `logs`, the steps of the turns under way: a sub-agent or a command opens what
 * it did, a to-do nothing.
 */
export function running({activity, tasks, logs, seen, agents, providers, now, browsers = [], computers = []}: {
  activity: Record<string, Activity>; tasks: Task[]; logs: Step[][]; seen: Map<string, number>;
  agents: Agent[]; providers: Provider[]; now: number; browsers?: BrowserSession[]; computers?: ComputerSession[];
}): Running[] {
  const browserRows: Running[] = [];
  const multipleBrowsers = browsers.length > 1;
  for (const session of browsers) {
    const owner = session.handle === 'lead' ? '' : roleLabel(session.handle);
    const name = multipleBrowsers && owner ? owner : 'Browser';
    const where = browserWhere(session);
    const who = owner ? `${owner} \u00b7 Browser` : 'Browser';
    browserRows.push({
      key: `browser:${session.id}`,
      kind: 'browser',
      name,
      tip: where ? `${who} \u2014 ${firstLine(where, 100)}` : who,
      at: session.startedAt || now,
      open: {browser: session.id},
    });
  }
  const computerRows: Running[] = [];
  for (const session of computers) {
    const app = session.app.trim() || 'App';
    const title = session.title.trim();
    const owner = session.handle === 'lead' ? '' : roleLabel(session.handle);
    const who = owner ? `${owner} \u00b7 ${app}` : app;
    computerRows.push({
      key: `computer:${session.id}`,
      kind: 'computer',
      name: app,
      tip: title && title !== app ? `${who} \u2014 ${firstLine(title, 100)}` : who,
      at: session.startedAt || now,
      open: {computer: session.id},
    });
  }
  const subagents: Running[] = [];
  const commands: Running[] = [];
  const todo: Running[] = [];
  const workingTasks = tasks.filter(task => task.status === 'working');
  // Workers running an active channel task are already shown as that task row; avoid duplicating them as separate subagents.
  const taskedHandles = new Set(workingTasks.map(task => task.handle));
  for (const item of Object.values(activity)) {
    if (!item.working || item.handle === 'lead' || taskedHandles.has(item.handle)) continue;
    const seat = agents.find(agent => agent.handle === item.handle);
    const model = item.author ? (seat ? authorModelName : authorModelSummary)(item.author, item.handle, agents, providers)
      : seat ? agentModelName(seat, providers) : undefined;
    subagents.push({key: `agent:${item.handle}`, kind: 'subagent', name: roleLabel(item.handle), model,
      at: seen.get(item.handle) ?? now, open: {handle: item.handle}});
  }
  for (const task of workingTasks) {
    const model = authorModelName(task.author, task.handle, agents, providers);
    const who = `${roleLabel(task.handle)} \u00b7 ${authorModelSummary(task.author, task.handle, agents, providers)}`;
    subagents.push({
      key: `task:${task.id}`,
      kind: 'subagent',
      name: roleLabel(task.handle),
      model,
      tip: `${who} \u2014 ${task.title}`,
      at: task.createdAt,
      open: {task: task.id},
    });
  }
  logs.forEach((steps, index) => {
    for (const item of cliRunning(steps, `${index}:`)) (item.kind === 'subagent' ? subagents : item.kind === 'command' ? commands : todo).push(item);
  });
  const oldest = (a: Running, b: Running) => a.at - b.at || a.name.localeCompare(b.name, undefined, {numeric: true});
  return [...browserRows.sort(oldest), ...computerRows.sort(oldest), ...subagents.sort(oldest), ...commands.sort(oldest), ...todo.sort(oldest)];
}

/** The rows the card shows, `most` lines in all, and how many more there are past them. No room for a line, none. */
export function shownRunning<T>(items: T[], most = MOST_RUNNING): {rows: T[]; more: number} {
  if (most < 1) return {rows: [], more: 0};
  return items.length > most ? {rows: items.slice(0, most - 1), more: items.length - most + 1} : {rows: items, more: 0};
}
