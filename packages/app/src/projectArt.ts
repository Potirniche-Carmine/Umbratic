import {projectPalettes} from './colors';

/** One shape of a project's picture, on a 100 × 100 square. */
export type ArtShape = {d: string; fill: string; opacity: number};
/** A project's generated picture: a ground running from one colour to another at an angle, and the shapes over it. */
export type ProjectArt = {ground: {from: string; to: string; angle: number}; shapes: ArtShape[]};

type Random = () => number;

/** Numbers from 0 to 1 that are always the same for the same seed (FNV-1a into mulberry32). */
function randomFrom(seed: string): Random {
  let state = 0x811c9dc5;
  for (let i = 0; i < seed.length; i++) state = Math.imul(state ^ seed.charCodeAt(i), 0x01000193);
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}

const at = (value: number) => Math.round(value * 100) / 100;
const between = (random: Random, low: number, high: number) => low + random() * (high - low);
const whole = (random: Random, low: number, high: number) => Math.floor(between(random, low, high + 1));

function disc(x: number, y: number, r: number): string {
  return `M${at(x - r)} ${at(y)}A${at(r)} ${at(r)} 0 1 0 ${at(x + r)} ${at(y)}A${at(r)} ${at(r)} 0 1 0 ${at(x - r)} ${at(y)}Z`;
}

type Palette = readonly [string, string, string, string, string];
const colorAt = (colors: Palette, i: number) => colors[i] ?? colors[0];

/** Hills one before the other, with a sun behind them. */
function dunes(random: Random, colors: Palette): ArtShape[] {
  const shapes: ArtShape[] = [{d: disc(between(random, 28, 72), between(random, 26, 40), between(random, 12, 19)), fill: colors[4], opacity: 1}];
  const lean = random() < 0.5 ? 1 : -1;
  for (let i = 0; i < 3; i++) {
    const top = 46 + i * 17 + between(random, -4, 4);
    const rise = between(random, 10, 18) * lean * (i % 2 ? -1 : 1);
    shapes.push({d: `M0 ${at(top + rise)}C30 ${at(top - rise * 1.4)} 62 ${at(top + rise * 1.6)} 100 ${at(top - rise)}V100H0Z`, fill: colorAt(colors, 3 - i), opacity: 1});
  }
  return shapes;
}

const RING_ORIGINS: readonly (readonly [number, number])[] = [[0, 100], [100, 100], [100, 0], [0, 0], [50, 100]];

/** Rings out from a corner or an edge. */
function rings(random: Random, colors: Palette): ArtShape[] {
  const [x, y] = RING_ORIGINS[whole(random, 0, 4)] ?? [0, 100];
  const count = whole(random, 4, 5);
  const widest = between(random, 88, 104);
  return Array.from({length: count}, (_, i) => ({d: disc(x, y, widest * (1 - i / count)), fill: colorAt(colors, 1 + (i % 4)), opacity: 1}));
}

const TILE_CORNERS: readonly (readonly [number, number])[] = [[0, 0], [50, 0], [0, 50], [50, 50]];

/** Four tiles, each a quarter disc, a disc, a half disc or a leaf. */
function tiles(random: Random, colors: Palette): ArtShape[] {
  const first = whole(random, 0, 3);
  return TILE_CORNERS.flatMap(([x, y], i) => {
    const back = colorAt(colors, 1 + ((first + i) % 4));
    const front = colorAt(colors, 1 + ((first + i + (i % 2 ? 1 : 2)) % 4));
    const [r, b] = [x + 50, y + 50];
    const drawn = [
      `M${x} ${y}H${r}A50 50 0 0 1 ${x} ${b}Z`,
      `M${r} ${b}H${x}A50 50 0 0 1 ${r} ${y}Z`,
      `M${x} ${b}V${y}A50 50 0 0 1 ${r} ${b}Z`,
      `M${x} ${y}A50 50 0 0 1 ${r} ${b}A50 50 0 0 1 ${x} ${y}Z`,
      `M${x} ${b}A25 25 0 0 1 ${r} ${b}Z`,
      disc(x + 25, y + 25, 15),
    ];
    return [{d: `M${x} ${y}H${r}V${b}H${x}Z`, fill: back, opacity: 1}, {d: drawn[whole(random, 0, drawn.length - 1)] ?? '', fill: front, opacity: 1}];
  });
}

/** Petals around the middle, seen through each other. */
function bloom(random: Random, colors: Palette): ArtShape[] {
  const count = whole(random, 5, 8);
  const long = between(random, 38, 46);
  const wide = between(random, 14, 22);
  const turn = random() * Math.PI;
  const petals = Array.from({length: count}, (_, i): ArtShape => {
    const angle = turn + (i * 2 * Math.PI) / count;
    const [cos, sin] = [Math.cos(angle), Math.sin(angle)];
    const point = (along: number, across: number) => `${at(50 + along * cos - across * sin)} ${at(50 + along * sin + across * cos)}`;
    return {d: `M50 50C${point(long * 0.35, wide)} ${point(long * 0.95, wide)} ${point(long, 0)}C${point(long * 0.95, -wide)} ${point(long * 0.35, -wide)} 50 50Z`,
      fill: colorAt(colors, 2 + (i % 3)), opacity: 0.82};
  });
  return [...petals, {d: disc(50, 50, between(random, 6, 9)), fill: colors[0], opacity: 1}];
}

/** Broad bands that bend across the square together. */
function ribbons(random: Random, colors: Palette): ArtShape[] {
  const bend = between(random, 26, 44) * (random() < 0.5 ? 1 : -1);
  const wide = between(random, 15, 20);
  const start = 50 - wide * 2;
  return [1, 2, 3, 4].map((color, i) => {
    const y = start + i * wide;
    const curve = (level: number) => `${at(level + bend)}C34 ${at(level + bend)} 66 ${at(level - bend)} 100 ${at(level - bend)}`;
    const back = `V${at(y + wide - bend)}C66 ${at(y + wide - bend)} 34 ${at(y + wide + bend)} 0 ${at(y + wide + bend)}Z`;
    return {d: `M0 ${curve(y)}${back}`, fill: colorAt(colors, color), opacity: 1};
  });
}

/** Rays from a point on the edge, with a disc over where they meet. */
function rays(random: Random, colors: Palette): ArtShape[] {
  const x = between(random, 20, 80);
  const count = whole(random, 7, 10);
  const shapes = Array.from({length: count}, (_, i): ArtShape => {
    const [from, to] = [(i * Math.PI) / count, ((i + 1) * Math.PI) / count];
    return {d: `M${at(x)} 84L${at(x - Math.cos(from) * 160)} ${at(84 - Math.sin(from) * 160)}L${at(x - Math.cos(to) * 160)} ${at(84 - Math.sin(to) * 160)}Z`,
      fill: colorAt(colors, 1 + (i % 3)), opacity: 1};
  });
  return [...shapes, {d: disc(x, 84, between(random, 22, 30)), fill: colors[4], opacity: 1}, {d: 'M0 84H100V100H0Z', fill: colors[0], opacity: 1}];
}

const KINDS = [dunes, rings, tiles, bloom, ribbons, rays];

/** The picture a seed draws: always the same one for the same seed. */
export function projectArt(seed: string): ProjectArt {
  const random = randomFrom(seed);
  const raw = projectPalettes.at(whole(random, 0, projectPalettes.length - 1)) ?? projectPalettes.at(0) ?? [];
  const [c0 = '', c1 = '', c2 = '', c3 = '', c4 = ''] = raw;
  const colors: Palette = [c0, c1, c2, c3, c4];
  const draw = KINDS[whole(random, 0, KINDS.length - 1)] ?? dunes;
  return {ground: {from: colors[0], to: colors[1], angle: whole(random, 0, 7) * 45}, shapes: draw(random, colors)};
}

/** A seed for a new picture. */
export function newSeed(): string {
  return Array.from({length: 4}, () => Math.floor(Math.random() * 0x10000).toString(16).padStart(4, '0')).join('');
}
