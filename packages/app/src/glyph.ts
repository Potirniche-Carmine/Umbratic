/**
 * An icon's outline as one path, and that path fitted to the pixels of a screen that has one pixel a point.
 *
 * Lucide draws on a 24-unit grid. Scaled to 14 or 16 points, its lines fall between pixels, and where a point is one
 * pixel each such line is smeared over two at half strength: uneven and soft. `outline(shapes, size, line)` moves
 * every point of the drawing onto the pixel grid and draws whole-pixel lines, as a font's hinting does, so each
 * straight line fills its own pixels. Without `line` the outline is the drawing as it is, on its own grid.
 */

/** One shape of a Lucide drawing: its tag and attributes. */
export type Shape = readonly [string, Readonly<Record<string, string | number | undefined>>];

type Point = {x: number; y: number};
type Step =
  | ({kind: 'M'} & Point)
  | ({kind: 'L'} & Point)
  | ({kind: 'C'; a: Point; b: Point} & Point)
  | ({kind: 'Q'; a: Point} & Point)
  | ({kind: 'A'; rx: number; ry: number; turn: number; large: boolean; sweep: boolean} & Point)
  | {kind: 'Z'};

const COUNTS: Partial<Record<string, number>> = {M: 2, L: 2, H: 1, V: 1, C: 6, S: 4, Q: 4, T: 2, A: 7, Z: 0};

/** The numbers of a path's command. An arc's two flags are single digits that may be written without a gap. */
function numbers(text: string, arc: boolean): number[] {
  const found: number[] = [];
  const number = /[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?/y;
  let at = 0;
  while (at < text.length) {
    if (/[\s,]/.test(text.charAt(at))) { at += 1; continue; }
    const flag = arc && (found.length % 7 === 3 || found.length % 7 === 4);
    if (flag) { found.push(text[at] === '1' ? 1 : 0); at += 1; continue; }
    number.lastIndex = at;
    const match = number.exec(text);
    if (!match) break;
    found.push(Number(match[0]));
    at = number.lastIndex;
  }
  return found;
}

/** A path's commands as absolute steps of lines, curves and arcs. */
function path(d: string): Step[] {
  const steps: Step[] = [];
  let here: Point = {x: 0, y: 0};
  let start: Point = here;
  let bent: Point | null = null;
  let last = '';
  for (const [, letter = '', rest = ''] of d.matchAll(/([MmLlHhVvCcSsQqTtAaZz])([^MmLlHhVvCcSsQqTtAaZz]*)/g)) {
    const kind = letter.toUpperCase();
    const relative = letter !== kind;
    const given = numbers(rest, kind === 'A');
    const count = COUNTS[kind] ?? 0;
    if (kind === 'Z') { steps.push({kind: 'Z'}); here = start; bent = null; last = kind; continue; }
    for (let at = 0; at + count <= given.length; at += count) {
      const n = (i: number) => given.at(at + i) ?? 0;
      const point = (x: number, y: number): Point => (relative ? {x: here.x + x, y: here.y + y} : {x, y});
      // A move's further pairs are lines.
      const now = kind === 'M' && at > 0 ? 'L' : kind;
      let to: Point;
      let control: Point | null = null;
      if (now === 'M') { to = point(n(0), n(1)); start = to; steps.push({kind: 'M', ...to}); }
      else if (now === 'L') { to = point(n(0), n(1)); steps.push({kind: 'L', ...to}); }
      else if (now === 'H') { to = {x: relative ? here.x + n(0) : n(0), y: here.y}; steps.push({kind: 'L', ...to}); }
      else if (now === 'V') { to = {x: here.x, y: relative ? here.y + n(0) : n(0)}; steps.push({kind: 'L', ...to}); }
      else if (now === 'C') { to = point(n(4), n(5)); control = point(n(2), n(3)); steps.push({kind: 'C', a: point(n(0), n(1)), b: control, ...to}); }
      else if (now === 'S') {
        const a: Point = bent && (last === 'C' || last === 'S') ? {x: 2 * here.x - bent.x, y: 2 * here.y - bent.y} : here;
        to = point(n(2), n(3)); control = point(n(0), n(1)); steps.push({kind: 'C', a, b: control, ...to});
      } else if (now === 'Q') { to = point(n(2), n(3)); control = point(n(0), n(1)); steps.push({kind: 'Q', a: control, ...to}); }
      else if (now === 'T') {
        control = bent && (last === 'Q' || last === 'T') ? {x: 2 * here.x - bent.x, y: 2 * here.y - bent.y} : here;
        to = point(n(0), n(1)); steps.push({kind: 'Q', a: control, ...to});
      } else { to = point(n(5), n(6)); steps.push({kind: 'A', rx: Math.abs(n(0)), ry: Math.abs(n(1)), turn: n(2), large: n(3) === 1, sweep: n(4) === 1, ...to}); }
      here = to; bent = control; last = now;
    }
  }
  return steps;
}

/** A drawing's shapes as steps: lines, rectangles with or without round corners, circles, and paths. */
function stepsOf(shapes: readonly Shape[]): Step[] {
  const steps: Step[] = [];
  for (const [tag, said] of shapes) {
    const n = (name: string) => Number(said[name] ?? 0);
    if (tag === 'path') steps.push(...path(String(said.d ?? '')));
    else if (tag === 'line') steps.push({kind: 'M', x: n('x1'), y: n('y1')}, {kind: 'L', x: n('x2'), y: n('y2')});
    else if (tag === 'circle') {
      const [cx, cy, r] = [n('cx'), n('cy'), n('r')];
      const half = {kind: 'A' as const, rx: r, ry: r, turn: 0, large: true, sweep: false};
      steps.push({kind: 'M', x: cx - r, y: cy}, {...half, x: cx + r, y: cy}, {...half, x: cx - r, y: cy}, {kind: 'Z'});
    } else if (tag === 'rect') {
      const [x, y, w, h] = [n('x'), n('y'), n('width'), n('height')];
      const rx = Math.min(n(said.rx === undefined ? 'ry' : 'rx'), w / 2);
      const ry = Math.min(n(said.ry === undefined ? 'rx' : 'ry'), h / 2);
      const corner = (cx: number, cy: number): Step => (rx && ry ? {kind: 'A', rx, ry, turn: 0, large: false, sweep: true, x: cx, y: cy} : {kind: 'L', x: cx, y: cy});
      steps.push({kind: 'M', x: x + rx, y}, {kind: 'L', x: x + w - rx, y}, corner(x + w, y + ry), {kind: 'L', x: x + w, y: y + h - ry},
        corner(x + w - rx, y + h), {kind: 'L', x: x + rx, y: y + h}, corner(x, y + h - ry), {kind: 'L', x, y: y + ry}, corner(x + rx, y), {kind: 'Z'});
    }
  }
  return steps;
}

const said = (value: number) => String(Math.round(value * 1000) / 1000);
const near = (one: number, other: number) => Math.abs(one - other) < 0.01;

/**
 * The drawing as one path. With `line`, the whole pixels its lines are wide, the path is in points of an icon `size`
 * points across, each point of it moved to where such a line fills whole pixels: a pixel's middle for an odd width,
 * its edge for an even one. A curve's handles move with the point they lead from or to, and a round corner or a
 * circle keeps touching the lines it joins by taking the room between its moved ends. Without `line` it is in the
 * drawing's own 24 units, as drawn.
 */
export function outline(shapes: readonly Shape[], size = 24, line?: number): string {
  const scale = line ? size / 24 : 1;
  const half = line && line % 2 ? 0.5 : 0;
  const fit = (value: number) => (line ? Math.round(value * scale - half) + half : value);
  const out: string[] = [];
  let from: Point = {x: 0, y: 0};
  let start: Point = from;
  for (const step of stepsOf(shapes)) {
    if (step.kind === 'Z') { out.push('Z'); from = start; continue; }
    const to = {x: fit(step.x), y: fit(step.y)};
    const xy = `${said(to.x)} ${said(to.y)}`;
    // A handle keeps its place beside the point it belongs to.
    const beside = (handle: Point, of: Point) => `${said(handle.x * scale + fit(of.x) - of.x * scale)} ${said(handle.y * scale + fit(of.y) - of.y * scale)}`;
    if (step.kind === 'M') { out.push(`M${xy}`); start = step; from = step; continue; }
    if (step.kind === 'L') { out.push(`L${xy}`); from = step; continue; }
    if (step.kind === 'C') { out.push(`C${beside(step.a, from)} ${beside(step.b, step)} ${xy}`); from = step; continue; }
    if (step.kind === 'Q') { out.push(`Q${beside(step.a, step)} ${xy}`); from = step; continue; }
    const [dx, dy] = [Math.abs(step.x - from.x), Math.abs(step.y - from.y)];
    const [across, down] = [Math.abs(to.x - fit(from.x)), Math.abs(to.y - fit(from.y))];
    let [rx, ry] = [step.rx * scale, step.ry * scale];
    if (line && !step.turn) {
      // A quarter turn between a level line and an upright one, and half of a circle.
      if (!step.large && near(dx, step.rx) && near(dy, step.ry)) [rx, ry] = [across, down];
      else if (near(step.rx, step.ry) && near(dy, 0) && near(dx, 2 * step.rx)) rx = ry = across / 2;
      else if (near(step.rx, step.ry) && near(dx, 0) && near(dy, 2 * step.ry)) rx = ry = down / 2;
    }
    if (!rx || !ry) out.push(`L${xy}`);
    else out.push(`A${said(rx)} ${said(ry)} ${said(step.turn)} ${step.large ? 1 : 0} ${step.sweep ? 1 : 0} ${xy}`);
    from = step;
  }
  return out.join('');
}
