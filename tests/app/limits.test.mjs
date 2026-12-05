import assert from 'node:assert/strict';
import test from 'node:test';
import {limitLabel, percent, resetLabel, shownLimit, usedAt} from '../../packages/app/src/limits.ts';

const now = 1_900_000_000_000;
const limit = (minutes, used, ahead) => ({minutes, used, resetsAt: ahead === null ? null : now / 1000 + ahead});

test('a ring shows the five-hour limit, or the weekly one when there is none', () => {
  const [session, week, month] = [limit(300, 42, 3600), limit(10080, 7, 86400), limit(43200, 3, null)];
  assert.equal(shownLimit([session, week]), session);
  assert.equal(shownLimit([week, session]), session);
  assert.equal(shownLimit([week, month]), week);
  assert.equal(shownLimit([month]), month);
  assert.equal(shownLimit([]), null);
});

test('a window that has started over is unused again', () => {
  assert.equal(usedAt(limit(300, 80, 60), now), 80);
  assert.equal(usedAt(limit(300, 80, -1), now), 0);
  assert.equal(usedAt(limit(300, 104, null), now), 104);
  assert.equal(percent(41.6), '42%');
});

test('windows are named by their length and say when they start over', () => {
  assert.deepEqual([300, 10080, 43200, 1440, 90].map(limitLabel), ['5-hour limit', 'Weekly limit', 'Monthly limit', '1-day limit', '90-minute limit']);
  assert.equal(resetLabel(limit(300, 1, 59 * 60), now), 'Resets in 59 min');
  assert.equal(resetLabel(limit(300, 1, 2 * 3600 + 14 * 60), now), 'Resets in 2 h 14 min');
  assert.equal(resetLabel(limit(10080, 1, 3 * 86400 + 5 * 3600), now), 'Resets in 3 d 5 h');
  assert.equal(resetLabel(limit(300, 1, -5), now), 'Has reset');
  assert.equal(resetLabel(limit(300, 1, null), now), null);
});
