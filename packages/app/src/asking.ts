import type {Asking} from './protocol';

/** What an agent's CLI asks before it uses a tool, in a line: who asks, the tool, and what it would do with it. */
export function askLine(asking: Asking): string {
  const asks = `${asking.agent} asks to use ${asking.tool}`;
  return asking.detail ? `${asks}: ${asking.detail}` : asks;
}
