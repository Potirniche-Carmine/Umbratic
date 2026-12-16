import assert from 'node:assert/strict';
import test from 'node:test';
import {asksFirst, deleteConfirm, downloadConfirm, localRow, percent, sizeLabel} from '../../packages/app/src/localModels.ts';

const GIB = 2 ** 30;
const model = (change = {}) => ({id: 'qwen4-35b-a3b', name: 'Qwen4 35B A3B', model: 'umbratic/qwen4-35b-a3b', size: 35_974_913_368, memory: 24 * GIB,
  fits: true, context: 131_072, output: 16_384, state: 'absent', done: 0, total: 35_974_913_368, step: null, error: null, ...change});
const support = {engine: 'splash', supported: true, reason: null, memory: 48 * GIB};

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

test('each state of a model reads as its row', () => {
  assert.deepEqual(localRow(model()), {status: null, reason: null, danger: false, action: 'download'});
  assert.deepEqual(localRow(model({done: 1000})), {status: null, reason: null, danger: false, action: 'resume'});
  assert.deepEqual(localRow(model({state: 'downloading', step: 'model', done: 34, total: 100})), {status: 'Downloading… 34%', reason: null, danger: false, action: 'cancel'});
  assert.equal(localRow(model({state: 'downloading', step: 'engine', done: 3, total: 100})).status, 'Downloading… 3%');
  assert.deepEqual(localRow(model({state: 'downloading', step: 'checking', done: 100, total: 100})), {status: 'Checking…', reason: null, danger: false, action: 'cancel'});
  assert.deepEqual(localRow(model({state: 'ready'})), {status: null, reason: null, danger: false, action: 'delete'});
  assert.deepEqual(localRow(model({state: 'failed', error: 'The download was cut off.'})), {status: null, reason: 'The download was cut off.', danger: true, action: 'download'});
  assert.equal(localRow(model({state: 'failed'})).reason, 'The download failed.');
  assert.deepEqual(localRow(model({fits: false, memory: 36 * GIB})), {status: null, reason: 'Needs 36 GB of memory', danger: false, action: null});
  assert.equal(localRow(model({fits: false, state: 'failed', error: 'x'})).action, null);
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
});

test('the delete dialog says how much room it frees', () => {
  assert.deepEqual(deleteConfirm(model()), {title: 'Delete Qwen4 35B A3B?', body: 'This frees 36 GB on this computer.'});
});
