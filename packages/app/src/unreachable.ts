/** What a link to an engine does about a request that a lost connection cut off (`docs/remote.md`, Reconnecting). */
import type {Methods} from './protocol';

/** What only asks: asked again by itself on the next connection when one is lost before the answer came. */
export const READS: ReadonlySet<keyof Methods> = new Set<keyof Methods>(['snapshot', 'board', 'automations.list',
  'skills.list', 'skills.get', 'artifacts.list', 'artifacts.read', 'artifacts.claude', 'artifacts.claudeRead',
  'channels.open',
  'channels.earlier', 'channels.git', 'steps', 'images.read', 'tasks.diff', 'files.read', 'files.part',
  'files.find', 'browse', 'browser.list', 'computer.list']);

const UNREACHABLE = ['The engine is not reachable.', 'The computer is not reachable.'];
/** Whether an error only says that the link was down: it is over once the link is up. */
export function saysUnreachable(message: string | null): boolean {
  return message !== null && UNREACHABLE.includes(message);
}
