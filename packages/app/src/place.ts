/** Where the window is, and the way there and back. */
export type Page = {kind: 'board'} | {kind: 'archived'} | {kind: 'notes' | 'artifacts'; projectId: string};
export type Place = Page | {kind: 'chat'; chatId: string};
/** The places been to, oldest first, and which of them is on screen: -1 before the first. */
export type History = {places: readonly Place[]; index: number};

export const BOARD: Page = {kind: 'board'};
export const NOWHERE: History = {places: [], index: -1};
const MOST_PLACES = 50;

export function placeKey(place: Place): string {
  switch (place.kind) {
    case 'chat': return `chat ${place.chatId}`;
    case 'notes': case 'artifacts': return `${place.kind} ${place.projectId}`;
    case 'board': case 'archived': return place.kind;
  }
}

/** Goes to `place`: what was ahead is forgotten. The same history when it is there already. */
export function visit(history: History, place: Place): History {
  const at = history.places.at(history.index);
  if (history.index >= 0 && at && placeKey(at) === placeKey(place)) return history;
  const places = [...history.places.slice(0, history.index + 1), place].slice(-MOST_PLACES);
  return {places, index: places.length - 1};
}

/** Takes out the places that are gone, and the same one twice in a row that leaves. */
export function withoutGone(history: History, alive: (place: Place) => boolean): History {
  const places: Place[] = [];
  let index = -1;
  history.places.forEach((place, at) => {
    const last = places.at(-1);
    if (alive(place) && !(last && placeKey(last) === placeKey(place))) places.push(place);
    if (at <= history.index) index = places.length - 1;
  });
  return places.length === history.places.length ? history : {places, index};
}

/** The history one step back or forward, and the place there; null at its end. */
export function step(history: History, by: -1 | 1): {history: History; place: Place} | null {
  const index = history.index + by;
  const place = index < 0 ? undefined : history.places[index];
  return place ? {history: {...history, index}, place} : null;
}
