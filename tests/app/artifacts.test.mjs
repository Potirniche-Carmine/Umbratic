import assert from 'node:assert/strict';
import test from 'node:test';
import {cardGrid, Previews, versionOf} from '../../packages/app/src/artifacts.ts';

test('each version of an artifact is its own', () => {
  const artifact = {id: 'a', projectId: 'p', channelId: 'c', title: 'Sales', path: '/x/Sales.html', provider: 'codex', createdAt: 1, updatedAt: 5};
  assert.equal(versionOf(artifact), '/x/Sales.html@5');
  assert.notEqual(versionOf(artifact), versionOf({...artifact, updatedAt: 6}));
});

test('cards fill the width they have', () => {
  assert.deepEqual(cardGrid(1080), {columns: 4, card: 255});
  assert.deepEqual(cardGrid(620), {columns: 2, card: 300});
  assert.deepEqual(cardGrid(200), {columns: 1, card: 200});
  assert.deepEqual(cardGrid(358, 150), {columns: 2, card: 169});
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
