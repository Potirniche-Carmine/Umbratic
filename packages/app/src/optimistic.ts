/** What the engine said, with the person's changes it has not answered yet on top. */

type Change<T> = (said: T) => T;

export class Overlay<T> {
  private readonly waiting: Change<T>[] = [];
  shown: T;

  constructor(private said: T, private readonly show: (shown: T) => void) { this.shown = said; }

  /** The engine says something new: what waits stays over it. */
  hear(change: Change<T>) {
    this.said = change(this.said);
    this.draw();
  }

  /** Shows `change` until `asked` is answered. Taken, it holds, with what `answered` adds; refused, it is gone. */
  async atOnce<R>(change: Change<T>, asked: Promise<R>, answered: (said: T, answer: R) => T = said => said): Promise<R> {
    this.waiting.push(change);
    this.draw();
    try {
      const answer = await asked;
      this.said = answered(change(this.said), answer);
      return answer;
    } finally {
      this.waiting.splice(this.waiting.indexOf(change), 1);
      this.draw();
    }
  }

  private draw() {
    this.shown = kept(this.shown, this.waiting.reduce((said, change) => change(said), this.said));
    this.show(this.shown);
  }
}

type Fields = Readonly<Record<string, unknown>>;

/** A plain object, as JSON makes them. Anything else, such as a Map, is only ever the same as itself. */
function isFields(value: unknown): value is Fields {
  return typeof value === 'object' && value !== null && Object.getPrototypeOf(value) === Object.prototype;
}

const isList = (value: unknown): value is readonly unknown[] => Array.isArray(value);

function keptList(last: readonly unknown[], next: readonly unknown[]): unknown[] {
  const byId = new Map<unknown, unknown>();
  for (const item of last) if (isFields(item) && 'id' in item) byId.set(item.id, item);
  return next.map((item, index) => kept(isFields(item) && 'id' in item ? byId.get(item.id) : last[index], item));
}

/** `next`, with every part that says what `last` said as the very same object, so what draws it need not draw again. */
export function kept<T>(last: unknown, next: T): T;
export function kept(last: unknown, next: unknown): unknown {
  if (Object.is(last, next)) return last;
  if (isList(last) && isList(next)) {
    const list = keptList(last, next);
    return list.length === last.length && list.every((item, index) => item === last[index]) ? last : list;
  }
  if (!isFields(last) || !isFields(next)) return next;
  const keys = Object.keys(next);
  const fields = Object.fromEntries(keys.map(key => [key, kept(last[key], next[key])]));
  return keys.length === Object.keys(last).length && keys.every(key => key in last && fields[key] === last[key]) ? last : fields;
}

type Item = {id: string};

/** `list` with `item` in the place of the one with its id, or at the end. */
export function put<T extends Item>(list: readonly T[], item: T): T[] {
  return list.some(one => one.id === item.id) ? list.map(one => (one.id === item.id ? item : one)) : [...list, item];
}

/** `list` with `change` on the items `ids` names. */
export function patch<T extends Item>(list: readonly T[], ids: readonly string[], change: Partial<T>): T[] {
  return list.map(item => (ids.includes(item.id) ? {...item, ...change} : item));
}

/** The items `ids` names first, in that order, then the rest as they were. */
export function reorderByIds<T extends Item>(list: readonly T[], ids: readonly string[]): T[] {
  const at = new Map(ids.map((id, index) => [id, index]));
  return [...list].sort((a, b) => (at.get(a.id) ?? ids.length) - (at.get(b.id) ?? ids.length));
}
