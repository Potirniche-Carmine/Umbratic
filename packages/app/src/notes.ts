/**
 * What each agent says it is doing right now, in the words its CLI gives: "Thinking", "Running npm test", or what the
 * agent itself called the command it runs. Kept apart from the app's state, so that a new note draws again only the
 * line that shows it.
 */
const notes = new Map<string, string>();
const listeners = new Set<() => void>();
const key = (workstreamId: string, handle: string) => `${workstreamId}\n${handle}`;

type Doing = {handle: string; working: boolean; note: string};

function told() {
  for (const listener of listeners) listener();
}

/** Keeps what an agent is doing now. One that is not at work is doing nothing. */
export function tellNote(workstreamId: string, doing: Doing) {
  const at = key(workstreamId, doing.handle);
  const note = doing.working ? doing.note : '';
  if ((notes.get(at) ?? '') === note) return;
  if (note) notes.set(at, note);
  else notes.delete(at);
  told();
}

/** Keeps what every agent of a workstream is doing, as the engine says it when the workstream is opened. */
export function keepNotes(workstreamId: string, all: Doing[]) {
  for (const at of [...notes.keys()]) if (at.startsWith(`${workstreamId}\n`)) notes.delete(at);
  for (const doing of all) if (doing.working && doing.note) notes.set(key(workstreamId, doing.handle), doing.note);
  told();
}

/** What an agent is doing now, in its own words: empty while it is not at work, or has not said. */
export function noteOf(workstreamId: string | null | undefined, handle: string): string {
  return workstreamId && handle ? notes.get(key(workstreamId, handle)) ?? '' : '';
}

/** Calls `heard` when any agent's note changes. Returns what stops it. */
export function listenNotes(heard: () => void): () => void {
  listeners.add(heard);
  return () => { listeners.delete(heard); };
}
