import type {Activity, Message} from './protocol';

/** A chat as this window has it. */
export type ChatLog = {
  messages: Message[];
  /** Earlier messages remain. */
  hasMore: boolean;
  loading: 'chat' | 'earlier' | null;
  activity: Record<string, Activity>;
};

export const EMPTY_CHAT: ChatLog = {messages: [], hasMore: false, loading: null, activity: {}};

/** Two parts of a chat as one, each message once, oldest first. The same list when `more` adds nothing. */
export function mergeMessages(list: Message[], more: Message[]): Message[] {
  const known = new Set(list.map(message => message.id));
  const added = more.filter(message => !known.has(message.id));
  return added.length ? [...list, ...added].sort((a, b) => a.seq - b.seq) : list;
}

/** Keeps `value` as the newest of at most `most`. */
export function remember<V>(map: Map<string, V>, key: string, value: V, most: number) {
  map.delete(key);
  map.set(key, value);
  if (map.size > most) for (const oldest of map.keys()) { map.delete(oldest); break; }
}
