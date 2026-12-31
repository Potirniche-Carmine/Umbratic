import assert from 'node:assert/strict';
import test from 'node:test';
import {aimsAt, placeMenu, placeSubmenu} from '../../packages/app/src/aim.ts';

// A submenu to the right of a menu whose right edge is at x 300, from y 100 to 300.
const right = {x: 304, y: 100, width: 180, height: 200};
// The same, to the left of a menu whose left edge is at x 500.
const left = {x: 316, y: 100, width: 180, height: 200};

test('a pointer heading for the submenu aims at it', () => {
  assert.equal(aimsAt({x: 100, y: 110}, {x: 140, y: 139}, right, 'right'), true);
  assert.equal(aimsAt({x: 100, y: 110}, {x: 140, y: 108}, right, 'right'), true);
  assert.equal(aimsAt({x: 700, y: 110}, {x: 660, y: 139}, left, 'left'), true);
});

test('a pointer going down the menu, or away from the submenu, aims nowhere', () => {
  assert.equal(aimsAt({x: 100, y: 110}, {x: 100, y: 139}, right, 'right'), false);
  assert.equal(aimsAt({x: 100, y: 110}, {x: 105, y: 139}, right, 'right'), false);
  assert.equal(aimsAt({x: 100, y: 110}, {x: 60, y: 139}, right, 'right'), false);
  assert.equal(aimsAt({x: 700, y: 110}, {x: 740, y: 139}, left, 'left'), false);
});

test('the triangle reaches a little past the submenu\'s ends, and no further', () => {
  // Straight along the line to the top corner, with and without the slack.
  assert.equal(aimsAt({x: 100, y: 200}, {x: 202, y: 146}, right, 'right'), true);
  assert.equal(aimsAt({x: 100, y: 200}, {x: 202, y: 146}, right, 'right', 0), false);
  assert.equal(aimsAt({x: 100, y: 200}, {x: 202, y: 254}, right, 'right'), true);
  assert.equal(aimsAt({x: 100, y: 200}, {x: 202, y: 256}, right, 'right'), false);
});

test('a pointer already at or past the submenu\'s edge aims nowhere', () => {
  assert.equal(aimsAt({x: 304, y: 110}, {x: 320, y: 139}, right, 'right'), false);
  assert.equal(aimsAt({x: 400, y: 110}, {x: 420, y: 139}, right, 'right'), false);
});

test('a submenu opens level with its row, to the right of the menu', () => {
  assert.deepEqual(placeSubmenu({x: 108, y: 200, width: 284, height: 29}, {width: 180, height: 120}, {width: 1000, height: 700}),
    {side: 'right', left: 404, top: 192});
});

test('without room on the right it opens to the left', () => {
  assert.deepEqual(placeSubmenu({x: 708, y: 200, width: 284, height: 29}, {width: 180, height: 120}, {width: 1008, height: 700}),
    {side: 'left', left: 516, top: 192});
});

test('without room on either side it takes the roomier one, inside the window', () => {
  const place = placeSubmenu({x: 60, y: 200, width: 284, height: 29}, {width: 180, height: 120}, {width: 480, height: 700});
  assert.deepEqual(place, {side: 'right', left: 292, top: 192});
  assert.deepEqual(placeSubmenu({x: 150, y: 200, width: 284, height: 29}, {width: 180, height: 120}, {width: 480, height: 700}),
    {side: 'left', left: 8, top: 192});
});

test('it stays inside the window from top to bottom', () => {
  const row = {x: 108, y: 640, width: 284, height: 29};
  assert.equal(placeSubmenu(row, {width: 180, height: 120}, {width: 1000, height: 700}).top, 572);
  assert.equal(placeSubmenu({...row, y: 2}, {width: 180, height: 120}, {width: 1000, height: 700}).top, 8);
  assert.equal(placeSubmenu(row, {width: 180, height: 900}, {width: 1000, height: 700}).top, 8);
});

test('a menu opens on the side with room for all of it', () => {
  const at = y => ({y, height: 0});
  assert.deepEqual(placeMenu(at(100), 120, 700, false, 0), {top: 100, above: false});
  // Low in the window: upward from the pointer.
  assert.deepEqual(placeMenu(at(650), 120, 700, false, 0), {bottom: 50, above: true});
  // Asked to open upward from near the top: downward.
  assert.deepEqual(placeMenu({y: 60, height: 20}, 120, 700, true, 8), {top: 88, above: false});
  // Room on neither side: all of it that fits, from the window's edge.
  assert.deepEqual(placeMenu(at(100), 180, 200, false, 0), {top: 12, above: false});
  assert.deepEqual(placeMenu(at(100), 400, 200, false, 0), {top: 8, above: false});
  // Not laid out yet: on the side asked for.
  assert.deepEqual(placeMenu(at(300), 0, 700, true, 8), {bottom: 408, above: true});
});
