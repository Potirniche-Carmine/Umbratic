import assert from 'node:assert/strict';
import test from 'node:test';
import {asksFirst, contextLabel, deleteAsksFirst, deleteConfirm, downloadConfirm, fitWords, kvLabel, localRow, percent, sizeLabel} from '../../packages/app/src/localModels.ts';

const GIB = 2 ** 30;
const model = (change = {}) => ({id: 'qwen4-35b-a3b', name: 'Qwen4 35B A3B', model: 'umbratic/qwen4-35b-a3b', size: 35_974_913_368, imported: false,
  detail: null, needs: 25.3 * GIB, fit: 'good', context: 65_536, maxContext: 1_048_576, contexts: [16_384, 65_536, 1_048_576], kv: 8, kvs: [4, 8, 16],
  output: 16_384, state: 'absent', done: 0, total: 35_974_913_368, step: null, error: null, ...change});
const support = {engine: 'splash', supported: true, reason: null, memory: 48 * GIB, room: 36 * GIB, graphics: 0};
const windows = {...support, engine: 'llamacpp', memory: 64 * GIB, room: 48 * GIB, graphics: 12 * GIB};

test('sizes read in whole GB from 10 GB, one decimal under it, and MB under 1 GB', () => {
  assert.equal(sizeLabel(35_974_913_368), '36 GB');
  assert.equal(sizeLabel(10e9), '10 GB');
  assert.equal(sizeLabel(9.96e9), '10.0 GB');
  assert.equal(sizeLabel(2_140_000_000), '2.1 GB');
  assert.equal(sizeLabel(142_486_895), '142 MB');
  assert.equal(sizeLabel(10), '1 MB');
});

test('a download says how far it is in whole percent, and 100 only once it is ready', () => {
  assert.equal(percent({done: 0, total: 0}), 0);
  assert.equal(percent({done: 34, total: 100}), 34);
  assert.equal(percent({done: 349, total: 1000}), 34);
  assert.equal(percent({done: 100, total: 100}), 99);
});

test('context lengths and cache precisions read as they are offered', () => {
  assert.deepEqual([16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576].map(contextLabel), ['16K', '32K', '64K', '128K', '256K', '512K', '1M']);
  assert.equal(contextLabel(8192), '8K');
  assert.deepEqual([4, 8, 16].map(kvLabel), ['4-bit', '8-bit', '16-bit']);
});

test('whether a model runs reads as what it needs against what there is', () => {
  assert.equal(fitWords(model(), support), 'Needs 26 of 36 GB');
  assert.equal(fitWords(model({fit: 'slow'}), {...support, memory: 24 * GIB, room: 16 * GIB}), 'Runs slowly: needs 26 GB, 16 GB here');
  assert.equal(fitWords(model({fit: 'none', needs: 52 * GIB}), support), 'Too large: needs 52 GB, 36 GB here');
  assert.equal(fitWords(model({needs: 9.5 * GIB}), windows), 'Needs 10 of 12 GB on the graphics card');
  assert.equal(fitWords(model({fit: 'slow', needs: 20 * GIB}), windows), 'Runs slowly: needs 20 GB, the graphics card has 12 GB');
  assert.equal(fitWords(model({fit: 'slow', needs: 20 * GIB}), {...windows, graphics: 0}), 'Runs slowly on the processor: needs 20 of 48 GB');
  assert.equal(fitWords(model(), {...support, memory: 0}), null);
});

test('each state of a model reads as its row', () => {
  const fits = 'Needs 26 of 36 GB';
  assert.deepEqual(localRow(model(), support), {status: null, reason: fits, danger: false, action: 'download'});
  assert.deepEqual(localRow(model({done: 1000}), support), {status: null, reason: fits, danger: false, action: 'resume'});
  assert.deepEqual(localRow(model({state: 'downloading', step: 'model', done: 34, total: 100}), support), {status: 'Downloading… 34%', reason: fits, danger: false, action: 'cancel'});
  assert.equal(localRow(model({state: 'downloading', step: 'engine', done: 3, total: 100}), support).status, 'Downloading… 3%');
  assert.equal(localRow(model({state: 'downloading', step: 'model', done: 3, total: 0}), support).status, 'Downloading…');
  assert.equal(localRow(model({state: 'downloading', step: 'checking', done: 100, total: 100}), support).status, 'Checking…');
  assert.equal(localRow(model({state: 'downloading', step: 'importing', done: 42, total: 100, imported: true}), support).status, 'Importing… 42%');
  assert.deepEqual(localRow(model({state: 'ready'}), support), {status: null, reason: fits, danger: false, action: 'delete'});
  assert.deepEqual(localRow(model({state: 'failed', error: 'The download was cut off.'}), support), {status: null, reason: 'The download was cut off.', danger: true, action: 'download'});
  assert.equal(localRow(model({state: 'failed'}), support).reason, 'The download failed.');
  // Too large: no download, whatever happened before.
  assert.deepEqual(localRow(model({fit: 'none', needs: 52 * GIB}), support), {status: null, reason: 'Too large: needs 52 GB, 36 GB here', danger: false, action: null});
  assert.equal(localRow(model({fit: 'none', state: 'failed', error: 'x'}), support).action, null);
  // A file brought in: one that is no model, or that Splash refused, is deleted; one too large is still listed.
  assert.deepEqual(localRow(model({imported: true, state: 'failed', error: 'It is not a model: it is not a GGUF file.'}), support),
    {status: null, reason: 'It is not a model: it is not a GGUF file.', danger: true, action: 'delete'});
  assert.equal(localRow(model({imported: true, state: 'ready', fit: 'none'}), support).action, 'delete');
  assert.equal(localRow(model({imported: true, state: 'absent', fit: 'none'}), support).action, 'download');
});

test('only a download that starts from nothing asks first', () => {
  assert.equal(asksFirst(model()), true);
  assert.equal(asksFirst(model({done: 5})), false);
  assert.equal(asksFirst(model({state: 'failed'})), false);
});

test('the download dialog names the size, and the engine when it comes with the model', () => {
  assert.deepEqual(downloadConfirm(model(), {support, engineReady: true, engineSize: 142_486_895}),
    {title: 'Download Qwen4 35B A3B?', body: 'OpenCode runs it on this computer. It is a 36 GB download.'});
  assert.equal(downloadConfirm(model(), {support, engineReady: false, engineSize: 142_486_895}).body,
    'OpenCode runs it on this computer with Splash. It is a 36 GB download, and 142 MB for Splash.');
  assert.equal(downloadConfirm(model({size: 20_666_062_280}), {support: {...support, engine: 'llamacpp'}, engineReady: false, engineSize: 31_000_000}).body,
    'OpenCode runs it on this computer with llama.cpp. It is a 21 GB download, and 31 MB for llama.cpp.');
  const brought = model({imported: true, name: 'Qwen3.5-9B'});
  assert.deepEqual(downloadConfirm(brought, {support: windows, engineReady: false, engineSize: 31_000_000}),
    {title: 'Download what Qwen3.5-9B needs?', body: 'OpenCode runs it on this computer with llama.cpp, a 31 MB download.'});
  assert.equal(downloadConfirm(brought, {support, engineReady: true, engineSize: 1}).body, 'Splash runs it with a small draft model of its family, a download from Hugging Face.');
});

test('the delete dialog says how much room it frees, and that a brought file goes', () => {
  assert.deepEqual(deleteConfirm(model()), {title: 'Delete Qwen4 35B A3B?', body: 'This frees 36 GB on this computer.'});
  assert.deepEqual(deleteConfirm(model({imported: true, name: 'Mine', size: 5_680_522_464})), {title: 'Delete Mine?', body: 'Its file leaves the models folder, which frees 5.7 GB.'});
  assert.equal(deleteAsksFirst(model({state: 'ready'})), true);
  assert.equal(deleteAsksFirst(model({imported: true, state: 'failed', done: 5})), true);
  // A file that never came in only leaves the list.
  assert.equal(deleteAsksFirst(model({imported: true, state: 'failed', done: 0})), false);
});
