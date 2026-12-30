import assert from 'node:assert/strict';
import test from 'node:test';
import {newestFirst, pageOf, stale, STALE_AFTER} from '../../packages/app/src/artifacts.ts';

test('a project’s artifacts and a Claude account’s make one kind of list, the last changed first', () => {
  const mine = {id: 'a', projectId: 'p', channelId: 'c', title: 'Sales', path: '/x/Sales.html', provider: 'codex', createdAt: 1, updatedAt: 5};
  assert.deepEqual(newestFirst([mine, {...mine, id: 'b', updatedAt: 9}]).map(item => item.key), ['b', 'a']);
  const [page, doc] = newestFirst([
    {title: 'Plan', url: 'https://claude.ai/artifact/d', updatedAt: '2026-08-01T00:00:00Z', page: false},
    {title: 'Cinder', url: 'https://claude.ai/artifact/c', updatedAt: '2026-08-31T00:00:00Z', page: true},
  ]);
  assert.deepEqual([page.title, page.page, page.artifact, doc.page], ['Cinder', true, undefined, false]);
  assert.equal(page.version, '2026-08-31T00:00:00Z');
  assert.equal(newestFirst([{title: 'x', url: 'u', updatedAt: '', page: true}])[0].at, 0);
});

test('the Claude account is asked again only when its list is old', () => {
  assert.ok(stale({at: null, items: []}, 0));
  assert.ok(!stale({at: 1000, items: []}, 1000 + STALE_AFTER));
  assert.ok(stale({at: 1000, items: []}, 1001 + STALE_AFTER));
});

test('an artifact shows under its title and keeps its kind', () => {
  const file = {path: '/d/20260831.html', relativePath: '20260831.html', name: '20260831.html', content: '', lines: 0, truncated: false, binary: false, size: 0};
  assert.equal(pageOf(file, 'Cinder').name, 'Cinder.html');
  assert.equal(pageOf(file, 'Cinder').relativePath, 'Cinder.html');
});
