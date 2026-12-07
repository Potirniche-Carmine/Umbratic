import test from 'node:test';
import assert from 'node:assert/strict';
import {cacheHitPercent, contextPercent, contextTone, formatTokens} from '../../packages/app/src/context.ts';

test('formatTokens scales cleanly across raw, thousands, and millions', () => {
  assert.equal(formatTokens(0), '0');
  assert.equal(formatTokens(-12), '0');
  assert.equal(formatTokens(950), '950');
  assert.equal(formatTokens(1000), '1k');
  assert.equal(formatTokens(48_240), '48.2k');
  assert.equal(formatTokens(200_000), '200k');
  assert.equal(formatTokens(1_000_000), '1M');
  assert.equal(formatTokens(1_250_000), '1.3M');
});

test('contextPercent clamps cleanly and handles zero windows', () => {
  assert.equal(contextPercent(0, 200_000), 0);
  assert.equal(contextPercent(50_000, 0), 0);
  assert.equal(contextPercent(48_000, 200_000), 24);
  assert.equal(contextPercent(250_000, 200_000), 100);
});

test('cacheHitPercent reports null before usage and clamps ratios', () => {
  assert.equal(cacheHitPercent(0, 0), null);
  assert.equal(cacheHitPercent(50_000, 0), 0);
  assert.equal(cacheHitPercent(48_000, 43_900), 91);
  assert.equal(cacheHitPercent(10_000, 12_000), 100);
});

test('contextTone transitions at 70% and 85%', () => {
  assert.equal(contextTone(0), 'normal');
  assert.equal(contextTone(69), 'normal');
  assert.equal(contextTone(70), 'warn');
  assert.equal(contextTone(84), 'warn');
  assert.equal(contextTone(85), 'danger');
  assert.equal(contextTone(100), 'danger');
});
