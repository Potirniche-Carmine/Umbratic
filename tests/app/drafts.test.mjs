import assert from 'node:assert/strict';
import test from 'node:test';
import {
  configureDraftImageStore, configureDraftSaver, draftHeightOf, draftImagesOf, draftOf, flushDrafts, hasDraft, hydrateDraftImages, hydrateDrafts, keepDraft, keepDraftHeight, keepDraftImages, loadDraftImages, markDraftCleared, sendDraft, stillCurrent,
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

test('remembered draft height stays per channel and clears when the draft is cleared or pruned', () => {
  keepDraft('h1', 'line 1\nline 2\nline 3');
  keepDraftHeight('h1', 92);
  assert.equal(draftHeightOf('h1'), 92);
  assert.equal(draftHeightOf('h2'), undefined);

  // Clearing the text clears its remembered height.
  keepDraft('h1', '');
  assert.equal(draftHeightOf('h1'), undefined);

  // Sending clears its remembered height too.
  keepDraft('h1', 'line 1\nline 2');
  keepDraftHeight('h1', 70);
  markDraftCleared('h1');
  assert.equal(draftHeightOf('h1'), undefined);

  // Pruning a removed channel clears its remembered height.
  keepDraft('h2', 'draft');
  keepDraftHeight('h2', 114);
  hydrateDrafts(undefined, new Set());
  assert.equal(draftHeightOf('h2'), undefined);

  // Non-positive or undefined clears.
  keepDraftHeight('h3', 80);
  keepDraftHeight('h3', 0);
  assert.equal(draftHeightOf('h3'), undefined);
  keepDraftHeight('h3', 80);
  keepDraftHeight('h3', undefined);
  assert.equal(draftHeightOf('h3'), undefined);
});

test('after a switch, an effect holding the last channel\'s pictures or text does not save them for the new one', () => {
  const a = [png(1)];
  const b = [png(2)];
  // The switch to B set the ref to B's pictures before A's effect ran.
  assert.equal(stillCurrent('b', 'b', b, a), false);
  assert.equal(stillCurrent('a', 'b', b, b), false);
  assert.equal(stillCurrent('b', 'b', b, b), true);
  assert.equal(stillCurrent('b', 'b', 'next', 'last'), false);
});

test('a snapshot that arrives while text is being saved does not put the older text back', async () => {
  let saved;
  configureDraftSaver(() => new Promise(resolve => { saved = resolve; }));
  const live = new Set(['s1']);
  hydrateDrafts({s1: 'old'}, live);
  keepDraft('s1', 'old and new');
  const flushed = flushDrafts('s1');
  await wait(0);
  hydrateDrafts({s1: 'old'}, live);
  assert.equal(draftOf('s1'), 'old and new');
  saved();
  await flushed;
  hydrateDrafts({s1: 'from elsewhere'}, live);
  assert.equal(draftOf('s1'), 'from elsewhere', 'once saved, the engine is believed again');
  configureDraftSaver(null);
});

test('a sent message does not come back as a draft while the engine takes it', async () => {
  store();
  const live = new Set(['s2']);
  keepDraft('s2', 'hello');
  let answer;
  const sent = sendDraft('s2', 'hello', [], () => new Promise(resolve => { answer = resolve; }));
  hydrateDrafts({s2: 'hello'}, live);
  assert.equal(draftOf('s2'), '');
  answer(true);
  assert.equal(await sent, true);
  assert.equal(hasDraft('s2'), false);
});

test('a message the engine does not take goes back in the draft, before what was written since', async () => {
  store();
  keepDraft('s3', 'first');
  keepDraftImages('s3', [png(1)]);
  let answer;
  const sent = sendDraft('s3', 'first', [png(1)], () => new Promise(resolve => { answer = resolve; }));
  assert.equal(hasDraft('s3'), false);
  keepDraft('s3', 'second');
  keepDraftImages('s3', [png(2)]);
  answer(false);
  assert.equal(await sent, false);
  assert.equal(draftOf('s3'), 'first\nsecond');
  assert.deepEqual(draftImagesOf('s3'), [png(1), png(2)]);
  assert.equal(await sendDraft('s3', 'third', [], () => Promise.reject(new Error('gone'))), false);
  assert.equal(draftOf('s3'), 'third');
});
