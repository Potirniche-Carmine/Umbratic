import test from 'node:test';
import assert from 'node:assert/strict';
import Module, {createRequire} from 'node:module';

const require = createRequire(import.meta.url);

// `useEngine.ts` imports React and native UI modules that `tests/app/run.mjs` does not bundle.
// Stub only those imports so we test the real `stabilizeSnapshot` directly.
const stubs = {
  react: {},
  './host': {},
  './Thumb': {},
  './engine': {},
  './notify': {},
  './notes': {},
};
const originalLoad = Module._load;
Module._load = function (request, parent, isMain) {
  if (Object.hasOwn(stubs, request)) return stubs[request];
  return originalLoad.apply(this, arguments);
};

const {DEFAULT_SETTINGS, stabilizeSnapshot} = require('../../packages/app/src/useEngine.js');

function baseSnapshot(overrides = {}) {
  return {
    providers: [],
    looked: true,
    projects: [],
    channels: [],
    team: {agents: [], access: 'auto'},
    current: null,
    settings: DEFAULT_SETTINGS,
    browser: {current: 'chromium', installed: [], downloaded: false, download: {progress: null, error: null}, megabytes: 0},
    dictation: false,
    drafts: {},
    draftImages: [],
    recovered: false,
    home: '/home/ada',
    data: '/home/ada/.umbratic',
    version: '0.3.10',
    ...overrides,
  };
}

test('stabilizeSnapshot returns prev when snapshot is unchanged', () => {
  const prev = baseSnapshot({dictation: true});
  const next = baseSnapshot({dictation: true});
  assert.equal(stabilizeSnapshot(prev, next), prev);
});

test('stabilizeSnapshot returns a new snapshot when only dictation changes', () => {
  const prev = baseSnapshot({dictation: false});
  const next = baseSnapshot({dictation: true});
  const result = stabilizeSnapshot(prev, next);
  assert.notEqual(result, prev);
  assert.equal(result.dictation, true);

  const off = stabilizeSnapshot(result, baseSnapshot({dictation: false}));
  assert.notEqual(off, result);
  assert.equal(off.dictation, false);
});

test('stabilizeSnapshot returns a new snapshot when looked or recovered changes', () => {
  const prev = baseSnapshot({looked: false, recovered: false});
  const looked = stabilizeSnapshot(prev, baseSnapshot({looked: true, recovered: false}));
  assert.notEqual(looked, prev);
  assert.equal(looked.looked, true);

  const recovered = stabilizeSnapshot(looked, baseSnapshot({looked: true, recovered: true}));
  assert.notEqual(recovered, looked);
  assert.equal(recovered.recovered, true);
});
