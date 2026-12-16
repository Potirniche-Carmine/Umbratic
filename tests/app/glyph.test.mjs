import assert from 'node:assert/strict';
import test from 'node:test';
import {outline} from '../../packages/app/src/glyph.ts';

const hash = [
  ['line', {x1: '4', x2: '20', y1: '9', y2: '9'}],
  ['line', {x1: '10', x2: '8', y1: '3', y2: '21'}],
];
const numbers = d => d.match(/-?\d+(\.\d+)?/g).map(Number);

test('a drawing is one path, as drawn on its own grid', () => {
  assert.equal(outline(hash), 'M4 9L20 9M10 3L8 21');
  assert.equal(outline([['path', {d: 'M2 3h4v5H2zm1 1 2 2'}]]), 'M2 3L6 3L6 8L2 8ZM3 4L5 6');
  // A circle is two halves, and a rectangle's round corners are quarter turns.
  assert.equal(outline([['circle', {cx: '12', cy: '12', r: '10'}]]), 'M2 12A10 10 0 1 0 22 12A10 10 0 1 0 2 12Z');
  assert.equal(outline([['rect', {x: '3', y: '3', width: '18', height: '18', rx: '2'}]]),
    'M5 3L19 3A2 2 0 0 1 21 5L21 19A2 2 0 0 1 19 21L5 21A2 2 0 0 1 3 19L3 5A2 2 0 0 1 5 3Z');
  // An arc's two flags may be written without a gap.
  assert.equal(outline([['path', {d: 'M2 2a2 2 0 012 2'}]]), 'M2 2A2 2 0 0 1 4 4');
});

test('fitted to a screen, every point of a one-pixel line is on a pixel\'s middle', () => {
  for (const size of [12, 13, 14, 15, 16, 18]) {
    for (const value of numbers(outline(hash, size, 1))) assert.equal(Math.abs(value % 1), 0.5, `${size}: ${value}`);
  }
  // A line two pixels wide is put on the pixels' edges.
  for (const value of numbers(outline(hash, 28, 2))) assert.equal(value % 1, 0);
});

test('a round corner keeps touching the lines it joins once its ends have moved', () => {
  const fitted = outline([['rect', {x: '3', y: '3', width: '18', height: '18', rx: '2'}]], 14, 1);
  const corners = [...fitted.matchAll(/A([\d.]+) ([\d.]+) 0 0 1 ([\d.]+) ([\d.]+)/g)];
  assert.equal(corners.length, 4);
  for (const [, rx, ry] of corners) assert.ok(Number(rx) === 1 && Number(ry) === 1, fitted);
});
