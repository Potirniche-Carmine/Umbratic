import assert from 'node:assert/strict';
import test from 'node:test';
import {loadedIn, asksFirst, contextLabel, deleteAsksFirst, deleteConfirm, dictationRow, downloadConfirm, engineRow, kvLabel, loadedLocal, localRow, needsWords, percent, sizeLabel, speedWords, verdict} from '../../packages/app/src/localModels.ts';

const GIB = 2 ** 30;
const model = (change = {}) => ({id: 'qwen4-35b-a3b', name: 'Qwen4 35B A3B', model: 'umbratic/qwen4-35b-a3b', size: 35_974_913_368, imported: false,
  detail: null, needs: 25.3 * GIB, fit: 'good', context: 65_536, maxContext: 1_048_576, contexts: [16_384, 65_536, 1_048_576], kv: 8, kvs: [4, 8, 16],
  output: 16_384, state: 'absent', done: 0, total: 35_974_913_368, step: null, error: null, loaded: false, inUse: false, subagents: true, ...change});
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

test('a model is marked recommended where it runs fast, and says what to expect where it does not', () => {
  assert.deepEqual(verdict(model(), support), {recommended: true, label: 'Recommended', note: null});
  assert.deepEqual(verdict(model({fit: 'slow'}), {...support, memory: 24 * GIB}), {recommended: false, label: 'Not recommended', note: 'It may run slowly on this Mac, or not load at all.'});
  assert.deepEqual(verdict(model({fit: 'none'}), support), {recommended: false, label: 'Too large', note: 'It needs more memory than this Mac has.'});
  assert.deepEqual(verdict(model(), windows), {recommended: true, label: 'Recommended', note: null});
  assert.equal(verdict(model({fit: 'slow'}), windows).note, 'It may run slowly on this computer, or not load at all.');
  assert.equal(verdict(model({fit: 'none'}), windows).note, 'It needs more memory than this computer has.');
  // A computer whose memory could not be told marks nothing.
  assert.equal(verdict(model(), {...support, memory: 0}), null);
});

test('a model\'s settings say the memory it needs, rounded up', () => {
  assert.equal(needsWords(model()), 'Needs about 26 GB of memory');
  assert.equal(needsWords(model({needs: 9.5 * GIB})), 'Needs about 10 GB of memory');
});

test('the model in memory is the one a chat marks, and the same one while nothing of it changes', () => {
  const other = model({id: 'qwen3.6-27b', name: 'Qwen3.6 27B', model: 'umbratic/qwen3.6-27b'});
  assert.equal(loadedLocal({models: [model(), other]}), null);
  const first = loadedLocal({models: [model({state: 'ready', loaded: true, inUse: true}), other]});
  assert.deepEqual(first, {id: 'qwen4-35b-a3b', model: 'umbratic/qwen4-35b-a3b', name: 'Qwen4 35B A3B', inUse: true});
  // A download going on beside it changes nothing of it.
  assert.equal(loadedLocal({models: [model({state: 'ready', loaded: true, inUse: true}), {...other, state: 'downloading', done: 5}]}, first), first);
  const idle = loadedLocal({models: [model({state: 'ready', loaded: true}), other]}, first);
  assert.notEqual(idle, first);
  assert.equal(idle.inUse, false);
  assert.equal(loadedLocal({models: [model({state: 'ready'}), other]}, idle), null);
});

test('each state of a model reads as its row', () => {
  // One that is recommended has no line under its name: its mark says so.
  const fits = null;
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
  assert.deepEqual(localRow(model({fit: 'none', needs: 52 * GIB}), support), {status: null, reason: 'It needs more memory than this Mac has.', danger: false, action: null});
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
  assert.equal(downloadConfirm(model({name: 'Qwen4 35B A3B Compact', size: 28_051_256_304}), {support: {...windows, engine: 'strata'}, engineReady: false, engineSize: 63_855_273}).body,
    'OpenCode runs it on this computer with Strata. It is a 28 GB download, and up to 2 GB for Strata and the engine for your graphics card.');
  const brought = model({imported: true, name: 'Qwen3.5-9B'});
  assert.deepEqual(downloadConfirm(brought, {support: windows, engineReady: false, engineSize: 31_000_000}),
    {title: 'Download what Qwen3.5-9B needs?', body: 'OpenCode runs it on this computer with llama.cpp, a 31 MB download.'});
  assert.equal(downloadConfirm(brought, {support, engineReady: true, engineSize: 1}).body, 'Splash runs it with a small draft model of its family, a download from Hugging Face.');
  // One that is not recommended here says so before any of it is fetched.
  assert.equal(downloadConfirm(model({fit: 'slow', name: 'Qwen3.6 27B', size: 16_500_000_000}), {support: windows, engineReady: true, engineSize: 1}).body,
    'OpenCode runs it on this computer. It is a 17 GB download. It may run slowly on this computer, or not load at all.');
  assert.equal(downloadConfirm({...brought, fit: 'none'}, {support: windows, engineReady: false, engineSize: 31_000_000}).body,
    'OpenCode runs it on this computer with llama.cpp, a 31 MB download. It needs more memory than this computer has.');
});

test('the delete dialog says how much room it frees, and that a brought file goes', () => {
  assert.deepEqual(deleteConfirm(model()), {title: 'Delete Qwen4 35B A3B?', body: 'This frees 36 GB on this computer.'});
  assert.deepEqual(deleteConfirm(model({imported: true, name: 'Mine', size: 5_680_522_464})), {title: 'Delete Mine?', body: 'Its file leaves the models folder, which frees 5.7 GB.'});
  assert.equal(deleteAsksFirst(model({state: 'ready'})), true);
  assert.equal(deleteAsksFirst(model({imported: true, state: 'failed', done: 5})), true);
  // A file that never came in only leaves the list.
  assert.equal(deleteAsksFirst(model({imported: true, state: 'failed', done: 0})), false);
});

test('a local model\'s speed is said in whole tokens a second, a slow one to a tenth', () => {
  assert.equal(speedWords(204.6), '205 tok/s');
  assert.equal(speedWords(91.7), '92 tok/s');
  assert.equal(speedWords(8.44), '8.4 tok/s');
});

test('the engine says its version, and offers the newest once its makers were asked', () => {
  const engine = (change = {}) => ({support, engine: {version: '1.8.2', tested: '1.8.2', latest: null, newer: false, checking: false, updating: false, done: 0, total: 0, error: null, ...change}});
  assert.deepEqual(engineRow(engine()), {name: 'Splash 1.8.2', status: null, update: null, back: null, check: true});
  assert.deepEqual(engineRow(engine({checking: true})), {name: 'Splash 1.8.2', status: 'Checking…', update: null, back: null, check: false});
  assert.deepEqual(engineRow(engine({latest: '1.8.2'})), {name: 'Splash 1.8.2', status: 'Up to date', update: null, back: null, check: true});
  assert.deepEqual(engineRow(engine({latest: '1.9.0', newer: true})), {name: 'Splash 1.8.2', status: null, update: 'Update to 1.9.0', back: null, check: false});
  assert.equal(engineRow(engine({latest: '1.9.0', newer: true, updating: true, done: 34, total: 100})).status, 'Updating… 34%');
  // After an update, the version Umbratic comes with is one press away.
  assert.deepEqual(engineRow(engine({version: '1.9.0', latest: '1.9.0'})), {name: 'Splash 1.9.0', status: 'Up to date', update: null, back: 'Use 1.8.2 again', check: true});
  // A check that failed says why under the row, not that all is well.
  assert.equal(engineRow(engine({latest: '1.8.2', error: 'The newest release could not be looked up.'})).status, null);
  assert.equal(engineRow({support: windows, engine: engine({version: 'b13361', tested: 'b13361'}).engine}).name, 'llama.cpp b13361');
  assert.equal(engineRow({support: {...windows, engine: 'strata'}, engine: engine({version: '0.1.84', tested: '0.1.84'}).engine}).name, 'Strata 0.1.84');
  assert.equal(engineRow({support, engine: null}), null);
});

test('the dictation model\u2019s switch is on from the moment it is asked for, and its row says where it stands', () => {
  const dictation = (change = {}) => ({supported: true, size: 455_459_054, state: 'absent', done: 0, total: 455_459_054, error: null, ...change});
  const what = 'Writes what you say on this computer, in place of the system\u2019s dictation.';
  assert.deepEqual(dictationRow(dictation()), {on: false, caption: `${what} A 455 MB download.`, danger: false});
  // With llama.cpp here already (the local models' own on Windows), only the model is left to download.
  assert.equal(dictationRow(dictation({size: 437_836_384})).caption, `${what} A 438 MB download.`);
  assert.deepEqual(dictationRow(dictation({state: 'downloading', done: 155_000_000})), {on: true, caption: 'Downloading\u2026 34%', danger: false});
  assert.deepEqual(dictationRow(dictation({state: 'downloading', done: 455_459_054})), {on: true, caption: 'Downloading\u2026 99%', danger: false});
  assert.deepEqual(dictationRow(dictation({state: 'ready', size: 437_836_384, done: 437_836_384, total: 437_836_384})), {on: true, caption: what, danger: false});
  // A download that failed turns the switch off and says why.
  assert.deepEqual(dictationRow(dictation({state: 'failed', error: 'The download stopped: no connection.'})),
    {on: false, caption: 'The download stopped: no connection.', danger: true});
});

test('a header speaks of the model in memory only where its chat has used it', () => {
  const loaded = {id: 'q', model: 'umbratic/q', name: 'Qwen', inUse: false};
  const qwen = {provider: 'opencode', model: 'umbratic/q'};
  const claude = {provider: 'claude', model: 'opus'};
  const chat = more => ({direct: false, agents: [claude, qwen], messages: [], tasks: [], ...more});
  // On the team, as the shared team puts it in every channel, but never at work here.
  assert.equal(loadedIn(loaded, chat({messages: [{author: null}, {author: claude}]})), null);
  assert.equal(loadedIn(loaded, chat({messages: [{author: qwen}]})), loaded);
  assert.equal(loadedIn(loaded, chat({tasks: [{author: qwen}]})), loaded);
  // It wrote here once and is off the team now.
  assert.equal(loadedIn(loaded, chat({agents: [claude], messages: [{author: qwen}]})), null);
  assert.equal(loadedIn(loaded, chat({direct: true, agents: [qwen]})), loaded);
  assert.equal(loadedIn(loaded, chat({direct: true, agents: [claude]})), null);
  assert.equal(loadedIn(null, chat({direct: true, agents: [qwen]})), null);
});
