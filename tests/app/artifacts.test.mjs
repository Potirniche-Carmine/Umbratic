import assert from 'node:assert/strict';
import test from 'node:test';
import {cardGrid, newestFirst, pageOf, Previews, stale, STALE_AFTER} from '../../packages/app/src/artifacts.ts';

test('a project’s artifacts and a Claude account’s make one kind of list, the last changed first', () => {
  const mine = {id: 'a', projectId: 'p', channelId: 'c', title: 'Sales', path: '/x/Sales.html', provider: 'codex', createdAt: 1, updatedAt: 5};
  assert.deepEqual(newestFirst([mine, {...mine, id: 'b', updatedAt: 9}]).map(item => item.key), ['b', 'a']);
  const [page, doc] = newestFirst([
    {title: 'Plan', url: 'https://claude.ai/artifact/d', updatedAt: '2026-08-01T00:00:00Z', page: false, kind: 'Docs'},
    {title: 'Cinder', url: 'https://claude.ai/artifact/c', updatedAt: '2026-08-31T00:00:00Z', page: true, kind: 'web page'},
  ]);
  assert.deepEqual([page.title, page.page, page.kind, page.artifact, doc.page, doc.kind], ['Cinder', true, 'web page', undefined, false, 'Docs']);
  assert.equal(page.version, '2026-08-31T00:00:00Z');
  assert.equal(newestFirst([{title: 'x', url: 'u', updatedAt: '', page: true, kind: ''}])[0].at, 0);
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

test('cards fill the width they have', () => {
  assert.deepEqual(cardGrid(1080), {columns: 4, card: 255});
  assert.deepEqual(cardGrid(620), {columns: 2, card: 300});
  assert.deepEqual(cardGrid(200), {columns: 1, card: 200});
});

test('a preview is asked for once, six at a time, and kept; one that failed is asked again', async () => {
  const previews = new Previews();
  let asked = 0, most = 0, now = 0;
  const ask = async () => { asked++; most = Math.max(most, ++now); await new Promise(resolve => setTimeout(resolve, 2)); now--; return `p${asked}`; };
  const all = Array.from({length: 20}, (_, i) => previews.load(`k${i}`, ask));
  assert.equal(previews.load('k0', ask), all[0]);
  await Promise.all(all);
  assert.deepEqual([asked, most], [20, 6]);
  assert.ok(previews.get('k3'));
  await previews.load('k3', ask);
  assert.equal(asked, 20);
  assert.equal(await previews.load('none', async () => null), null);
  assert.equal(previews.get('none'), null);
  assert.equal(await previews.load('bad', async () => { throw new Error('gone'); }), null);
  assert.equal(previews.get('bad'), undefined);
});
