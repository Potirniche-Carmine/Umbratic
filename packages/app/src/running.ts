// What is running in the open chat right now, for the small card over its messages: the subagents at work and the
// tasks being worked on, each with when it started.
import type {Activity, Agent, Provider, Step, Task} from './protocol';
import {actOf} from './stretches';
import {agentModelName, authorModelName, roleLabel} from './team';

/** A subagent: one the engine runs (a DM's subagent, a channel's worker or reviewer), or a sub-agent of a CLI's own.
 * A task: one of the lead's tasks being worked on, or a to-do a CLI has started and not finished. */
export type RunningKind = 'subagent' | 'task';

/** One thing running: what it is called, the model it runs on when there is one, when it started, and what opens it,
 * when there is a place for it: an agent's log (by handle) or a task's thread (by id). */
export type Running = {
  key: string;
  kind: RunningKind;
  name: string;
  model?: string;
  at: number;
  open?: {handle: string} | {task: string};
};

/** The rows the card shows at most: beyond that, a last row says how many more there are. */
export const MOST_RUNNING = 5;

/** A step's first line, cut short: what a sub-agent was asked, as its row names it. */
function firstLine(text: string, most = 80): string {
  const line = text.trim().split('\n')[0].trim();
  return line.length > most ? `${line.slice(0, most - 1).trimEnd()}…` : line;
}

/**
 * The sub-agents of a CLI's own and the to-dos still going in the steps of one agent's turn under way, oldest first.
 * A CLI does not say when its sub-agent is done: one counts as done once the agent that started it takes a step of its
 * own again (a step not inside any sub-agent). A to-do is going from its "Started task" until its "Completed task", and
 * a sub-agent's to-dos end with that sub-agent. `key` tells the agent's log apart from others'.
 */
export function cliRunning(steps: Step[], key = ''): Running[] {
  /** The sub-agent calls still going, by the call of whoever started them ("" for the agent itself). */
  const open = new Map<string, Step[]>();
  const done = new Set<string>();
  const close = (scope: string) => {
    const calls = open.get(scope);
    if (!calls) return;
    open.delete(scope);
    for (const call of calls) {
      done.add(call.call!);
      close(call.call!);
    }
  };
  const todos = new Map<string, {step: Step; title: string; scope: string}>();
  for (const step of steps) {
    const scope = step.within ?? '';
    if (done.has(scope)) continue;
    if (step.kind === 'output') continue;
    const act = step.kind === 'tool' ? actOf({step}) : null;
    if (act === 'agent' && step.call) {
      const calls = open.get(scope);
      if (calls) calls.push(step);
      else open.set(scope, [step]);
      continue;
    }
    // Anything else the agent does itself means the sub-agents it started have come back.
    close(scope);
    if (act === 'taskStarted' || act === 'taskCompleted') {
      const title = step.body.replace(/^(Started|Completed) task\s*/, '').trim();
      if (!title) continue;
      const id = `${scope}\0${title}`;
      if (act === 'taskCompleted') todos.delete(id);
      else if (!todos.has(id)) todos.set(id, {step, title, scope});
    }
  }
  const out: Running[] = [];
  for (const calls of open.values()) {
    for (const call of calls) {
      out.push({key: `${key}agent:${call.id}`, kind: 'subagent', name: (call.detail && firstLine(call.detail)) || 'Sub-agent', at: call.at});
    }
  }
  for (const todo of todos.values()) {
    if (todo.scope && done.has(todo.scope)) continue;
    out.push({key: `${key}todo:${todo.step.id}`, kind: 'task', name: todo.title, at: todo.step.at});
  }
  return out;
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

/**
 * Everything running in a chat, subagents first, then tasks, each oldest first. The agents at work other than the lead
 * (a DM's subagents; a channel's workers and reviewer), which open their log; a channel's tasks being worked on, which
 * open their thread; and the sub-agents and to-dos in `logs`, the steps of the turns under way, which open nothing.
 */
export function running({activity, tasks, logs, seen, agents, providers, now}: {
  activity: Record<string, Activity>; tasks: Task[]; logs: Step[][]; seen: Map<string, number>;
  agents: Agent[]; providers: Provider[]; now: number;
}): Running[] {
  const subagents: Running[] = [];
  const todo: Running[] = [];
  for (const item of Object.values(activity)) {
    if (!item.working || item.handle === 'lead') continue;
    const seat = agents.find(agent => agent.handle === item.handle);
    const model = item.author ? authorModelName(item.author, item.handle, agents, providers)
      : seat ? agentModelName(seat, providers) : undefined;
    subagents.push({key: `agent:${item.handle}`, kind: 'subagent', name: roleLabel(item.handle), model,
      at: seen.get(item.handle) ?? now, open: {handle: item.handle}});
  }
  for (const task of tasks) {
    if (task.status === 'working') todo.push({key: `task:${task.id}`, kind: 'task', name: task.title, at: task.createdAt, open: {task: task.id}});
  }
  logs.forEach((steps, index) => {
    for (const item of cliRunning(steps, `${index}:`)) (item.kind === 'subagent' ? subagents : todo).push(item);
  });
  const oldest = (a: Running, b: Running) => a.at - b.at || a.name.localeCompare(b.name, undefined, {numeric: true});
  return [...subagents.sort(oldest), ...todo.sort(oldest)];
}

/** The rows the card shows, and how many more there are past them. */
export function shownRunning<T>(items: T[], most = MOST_RUNNING): {rows: T[]; more: number} {
  return items.length > most ? {rows: items.slice(0, most - 1), more: items.length - most + 1} : {rows: items, more: 0};
}
