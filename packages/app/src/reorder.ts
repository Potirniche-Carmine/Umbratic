/** Where a row dragged in a list goes. Rows are one height, `pitch` apart. */

/** How far, up or down, a pointer held on a row moves before it drags it rather than clicks it. */
export const DRAG_SLOP = 4;

/** How far the row at `from` is drawn from its place, `dy` from where it was taken: never past either end. */
export function dragOffset(from: number, dy: number, pitch: number, count: number): number {
  return Math.max(-from * pitch, Math.min((count - 1 - from) * pitch, dy));
}

/** The place the row at `from` would be dropped at: the one it is more than half way into. */
export function dropIndex(from: number, dy: number, pitch: number, count: number): number {
  if (pitch <= 0) return from;
  return Math.round(from + dragOffset(from, dy, pitch, count) / pitch);
}

/** How far the row at `index` steps aside while the one at `from` hovers over `to`. */
export function rowShift(index: number, from: number, to: number, pitch: number): number {
  if (index > from && index <= to) return -pitch;
  if (index < from && index >= to) return pitch;
  return 0;
}

/** The list with what was at `from` at `to`. */
export function moved<T>(list: readonly T[], from: number, to: number): T[] {
  const next = list.slice();
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}
