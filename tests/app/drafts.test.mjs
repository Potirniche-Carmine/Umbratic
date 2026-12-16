import assert from 'node:assert/strict';
import test from 'node:test';
import {
  configureDraftImageStore, draftImagesOf, flushDrafts, hasDraft, hydrateDraftImages, keepDraftImages, loadDraftImages, markDraftCleared,
} from '../../packages/app/src/drafts.ts';

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const png = n => ({uri: `data:image/png;base64,${n}`, mediaType: 'image/png'});

function store(saved = {}) {
  const saves = [];
  const loads = [];
  configureDraftImageStore({
    save: (id, images) => { saves.push([id, images]); if (images.length) saved[id] = images; else delete saved[id]; },
    load: id => { loads.push(id); return Promise.resolve(saved[id] ?? []); },
  });
  return {saves, loads};
}

test('pictures pasted together are kept at once, saved in one go, and count as a draft', async () => {
  const {saves} = store();
  keepDraftImages('a', [png(1)]);
  keepDraftImages('a', [png(1), png(2)]);
  assert.equal(hasDraft('a'), true);
  assert.deepEqual(draftImagesOf('a'), [png(1), png(2)]);
  await wait(250);
  assert.deepEqual(saves, [['a', [png(1), png(2)]]]);
  keepDraftImages('a', [png(1), png(2)]);
  await flushDrafts();
  assert.equal(saves.length, 1, 'the same pictures are not saved again');
  keepDraftImages('a', []);
  await flushDrafts('a');
  assert.deepEqual(saves[1], ['a', []]);
  assert.equal(hasDraft('a'), false);
});

test('after a restart the pictures of a channel the snapshot names are fetched once, and only for it', async () => {
  const {loads, saves} = store({b: [png(3)]});
  hydrateDraftImages(['b'], new Set(['b', 'c']));
  assert.equal(hasDraft('b'), true);
  assert.equal(hasDraft('c'), false);
  // An empty box opening on the channel does not clear what is saved.
  keepDraftImages('b', []);
  assert.deepEqual(await loadDraftImages('b'), [png(3)]);
  assert.deepEqual(await loadDraftImages('c'), []);
  assert.deepEqual(loads, ['b']);
  assert.deepEqual(draftImagesOf('b'), [png(3)]);
  await flushDrafts();
  assert.deepEqual(saves, []);
});

test('an older engine without draftImages does not break, and sending clears the pictures without a save', async () => {
  const {saves} = store();
  hydrateDraftImages(undefined, new Set(['d']));
  keepDraftImages('d', [png(4)]);
  markDraftCleared('d');
  assert.equal(hasDraft('d'), false);
  assert.deepEqual(draftImagesOf('d'), []);
  await wait(250);
  assert.deepEqual(saves, []);
  configureDraftImageStore(null);
});
