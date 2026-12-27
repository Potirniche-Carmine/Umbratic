import assert from 'node:assert/strict';
import test from 'node:test';
import {holdHover, releaseHover, settleHover} from '../../packages/app/src/hover.ts';

/** A view and what is drawn in it. */
const view = (...inside) => {
  const place = {contains: other => other === place || inside.some(child => child.contains(other))};
  return place;
};

test('a view the pointer left without the browser saying so is let go of', () => {
  const label = view(), row = view(label), next = view();
  let left = 0;
  holdHover({currentTarget: row, target: label}, () => { left++; });
  settleHover(label);
  settleHover(row);
  assert.equal(left, 0);
  settleHover(next);
  assert.equal(left, 1);
  settleHover(next);
  assert.equal(left, 1);
});

test('a view that was told is not told again', () => {
  const row = view();
  let left = 0;
  holdHover({currentTarget: row}, () => { left++; });
  releaseHover({currentTarget: row});
  settleHover(null);
  assert.equal(left, 0);
});

test('only the views around the pointer stay, and none once it is out of the window', () => {
  const button = view(), row = view(button);
  const left = [];
  holdHover({currentTarget: row}, () => left.push('row'));
  // The browser's own event, once it has been handled.
  holdHover({currentTarget: null, target: button}, () => left.push('button'));
  settleHover(row);
  assert.deepEqual(left, ['button']);
  settleHover(null);
  assert.deepEqual(left, ['button', 'row']);
});

test('an event that names no view holds nothing', () => {
  holdHover(undefined, () => assert.fail());
  holdHover({nativeEvent: {}}, () => assert.fail());
  releaseHover(null);
  settleHover(null);
});
