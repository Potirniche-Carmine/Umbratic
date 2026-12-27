/**
 * What the pointer is over in a browser (and the Linux app). A browser does not say that the pointer left a view when
 * what was under it there was taken away or redrawn, so each hovered view is held here until it is left, and let go
 * of as soon as the pointer turns up outside it.
 */
type Place = {contains(other: unknown): boolean};
const held = new Map<Place, Set<() => void>>();

/** The view a hover event is about: React's say it as `currentTarget`, the browser's own keep only `target`. */
function placeOf(event: unknown): Place | null {
  const {currentTarget, target} = (event ?? {}) as {currentTarget?: unknown; target?: unknown};
  const place = (currentTarget ?? target) as Place | null | undefined;
  return typeof place?.contains === 'function' ? place : null;
}

/** The pointer came over a view: `leave` is called if it is found elsewhere before `releaseHover`. */
export function holdHover(event: unknown, leave: () => void): void {
  const place = placeOf(event);
  if (!place) return;
  const leaves = held.get(place);
  if (leaves) leaves.add(leave);
  else held.set(place, new Set([leave]));
}

/** The pointer left a view, and the view was told. */
export function releaseHover(event: unknown): void {
  const place = placeOf(event);
  if (place) held.delete(place);
}

/** The pointer is over `target` now, or over nothing of the window (null): every held view it is not in is left. */
export function settleHover(target: unknown): void {
  for (const [place, leaves] of [...held]) {
    if (target && place.contains(target)) continue;
    held.delete(place);
    for (const leave of leaves) leave();
  }
}
