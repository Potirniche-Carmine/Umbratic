/** Where a submenu opens beside its menu, and whether the pointer is on its way there. Plain geometry, in the top layer's points. */

export type Point = {x: number; y: number};
export type Box = {x: number; y: number; width: number; height: number};
export type Size = {width: number; height: number};
/** Which side of the menu a submenu opens on. */
export type Side = 'right' | 'left';

/** The room kept between a submenu and the window's edges. */
const MARGIN = 8;
/** How far a submenu stands off its menu's edge. */
const GAP = 4;
/** How far the menu's rows are inset from its edges. */
const INSET = 8;

function cross(a: Point, b: Point, p: Point): number {
  return (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
}

/**
 * Whether the pointer, gone from `from` to `to`, is heading for the submenu at `box` on `side`: `to` lies in the
 * triangle from `from` to the submenu's near edge, `slack` points taller at each end. A pointer already at or past
 * that edge, or one not moving toward it, aims nowhere.
 */
export function aimsAt(from: Point, to: Point, box: Box, side: Side, slack = 8): boolean {
  const edge = side === 'right' ? box.x : box.x + box.width;
  const toward = side === 'right' ? 1 : -1;
  if ((edge - from.x) * toward <= 0 || (to.x - from.x) * toward < 0) return false;
  const top = {x: edge, y: box.y - slack};
  const bottom = {x: edge, y: box.y + box.height + slack};
  const a = cross(from, top, to); const b = cross(top, bottom, to); const c = cross(bottom, from, to);
  return (a >= 0 && b >= 0 && c >= 0) || (a <= 0 && b <= 0 && c <= 0);
}

/**
 * Where a submenu of `size` goes for the menu row at `row`: level with the row, beside the menu's right edge, or its
 * left when the window has no room there, and kept inside the window.
 */
export function placeSubmenu(row: Box, size: Size, viewport: Size): {side: Side; left: number; top: number} {
  const menuLeft = row.x - INSET; const menuRight = row.x + row.width + INSET;
  const roomRight = viewport.width - MARGIN - (menuRight + GAP);
  const roomLeft = menuLeft - GAP - MARGIN;
  const side: Side = roomRight >= size.width || roomRight >= roomLeft ? 'right' : 'left';
  const wanted = side === 'right' ? menuRight + GAP : menuLeft - GAP - size.width;
  const left = Math.max(MARGIN, Math.min(wanted, viewport.width - MARGIN - size.width));
  // The first row of the submenu sits level with the row: the panel's own padding above it.
  const top = Math.max(MARGIN, Math.min(row.y - INSET, viewport.height - MARGIN - size.height));
  return {side, left, top};
}

/**
 * Where a menu of `height` goes down the window, and whether it opens upward: on the side it was asked for while all
 * of it fits there, else on the other when it fits there, else wherever the window shows the most of it. A height of
 * 0, before the menu has been laid out, keeps the side it was asked for.
 */
export function placeMenu(anchor: {y: number; height: number}, height: number, windowHeight: number, above: boolean, offset: number): {top: number; above: boolean} | {bottom: number; above: boolean} {
  const under = anchor.y + anchor.height + offset;
  const over = anchor.y - offset;
  const fitsUnder = under + height <= windowHeight - MARGIN;
  const fitsOver = over - height >= MARGIN;
  const upward = above ? fitsOver || !fitsUnder : !fitsUnder && fitsOver;
  const most = Math.max(MARGIN, windowHeight - MARGIN - Math.max(height, 56));
  return upward
    ? {bottom: Math.max(MARGIN, Math.min(windowHeight - over, most)), above: true}
    : {top: Math.max(MARGIN, Math.min(under, most)), above: false};
}
