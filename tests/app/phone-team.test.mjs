import assert from 'node:assert/strict';
import test from 'node:test';
import {MOST_WORKERS} from '../../packages/app/src/team.ts';
import {
  addDmModel,
  addWorkerSeat,
  hasAnyLimitRing,
  knownFolders,
  LIMIT_NEARLY_USED,
  limitRingColor,
  modelEffortOptions,
  removeDmModel,
  removeWorkerSeat,
  setAllWorkersSeat,
  setReviewerSeat,
  setWorkerSeat,
  toggleReview,
} from '../../packages/app/src/phone/teamHelpers.ts';

const opus = {provider: 'claude', model: 'claude-opus-4', effort: 'high', fast: true};
const sonnet = {provider: 'claude', model: 'claude-sonnet-4', effort: 'medium', fast: false};
const gpt = {provider: 'codex', model: 'gpt-5', effort: 'default', fast: false};

const providers = [
  {id: 'claude', name: 'Claude', agent: 'Claude', signedIn: true, tellsLimits: true, limits: [], models: [{id: 'claude-opus-4', label: 'Opus 4', efforts: ['low', 'high'], fast: true}]},
  {id: 'codex', name: 'Codex', agent: 'Codex', signedIn: true, tellsLimits: true, limits: [], models: [{id: 'gpt-5', label: 'GPT-5', efforts: [], fast: false}]},
  {id: 'opencode', name: 'OpenCode', agent: 'OpenCode', signedIn: true, tellsLimits: false, limits: [], models: [{id: 'oc-1', label: 'OC 1', efforts: [], fast: false}]},
];

const baseTeam = () => ({lead: opus, workers: [sonnet], reviewer: gpt, review: true, access: 'auto'});

test('addWorkerSeat copies the last worker seat and stops at MOST_WORKERS', () => {
  let setup = addWorkerSeat(baseTeam());
  assert.deepEqual(setup.workers, [sonnet, sonnet]);
  while (setup.workers.length < MOST_WORKERS) setup = addWorkerSeat(setup);
  assert.equal(setup.workers.length, MOST_WORKERS);
  const capped = addWorkerSeat(setup);
  assert.equal(capped, setup);
});

test('addWorkerSeat uses null when workers list is empty', () => {
  const setup = addWorkerSeat({...baseTeam(), workers: []});
  assert.deepEqual(setup.workers, [null]);
});

test('removeWorkerSeat removes the requested index but keeps at least one worker', () => {
  const setup = {...baseTeam(), workers: [opus, sonnet, gpt]};
  const removed = removeWorkerSeat(setup, 1);
  assert.deepEqual(removed.workers, [opus, gpt]);
  const single = {...baseTeam(), workers: [opus]};
  assert.equal(removeWorkerSeat(single, 0), single);
  assert.equal(removeWorkerSeat(setup, -1), setup);
  assert.equal(removeWorkerSeat(setup, 9), setup);
});

test('setWorkerSeat and setAllWorkersSeat update workers cleanly', () => {
  const setup = {...baseTeam(), workers: [opus, sonnet]};
  assert.deepEqual(setWorkerSeat(setup, 1, gpt).workers, [opus, gpt]);
  assert.equal(setWorkerSeat(setup, 5, gpt), setup);
  assert.deepEqual(setAllWorkersSeat(setup, null).workers, [null, null]);
});

test('toggleReview and setReviewerSeat manage review flag and remembered reviewer', () => {
  const off = toggleReview(baseTeam(), false, gpt);
  assert.equal(off.review, false);
  assert.deepEqual(off.reviewer, gpt);
  const backOn = toggleReview(off, true, sonnet);
  assert.equal(backOn.review, true);
  assert.deepEqual(backOn.reviewer, sonnet);
  const picked = setReviewerSeat(off, null);
  assert.equal(picked.review, true);
  assert.equal(picked.reviewer, null);
});

test('addDmModel expands implicit defaults, skips duplicates, and appends new models', () => {
  const added = addDmModel([], providers, {provider: 'grok', model: 'grok-4', effort: 'default', fast: false});
  assert.equal(added.length, 4);
  assert.deepEqual(added.map(s => `${s.provider}/${s.model}`), ['claude/claude-opus-4', 'codex/gpt-5', 'opencode/oc-1', 'grok/grok-4']);
  const dup = addDmModel(added, providers, {provider: 'claude', model: 'claude-opus-4', effort: 'low', fast: false});
  assert.equal(dup.length, 4);
});

test('removeDmModel expands implicit defaults and removes matching provider/model', () => {
  const removed = removeDmModel([], providers, {provider: 'codex', model: 'gpt-5'});
  assert.deepEqual(removed.map(s => `${s.provider}/${s.model}`), ['claude/claude-opus-4', 'opencode/oc-1']);
  const kept = [opus, sonnet];
  const removedKept = removeDmModel(kept, providers, {provider: 'claude', model: 'claude-opus-4'});
  assert.deepEqual(removedKept, [sonnet]);
});

test('knownFolders returns unique non-null folders sorted by basename', () => {
  const channels = [
    {folder: '/Users/dev/zeta'},
    {folder: null},
    {folder: '/Users/dev/alpha'},
    {folder: '/Users/dev/zeta'},
    {folder: 'C:\\work\\beta'},
  ];
  assert.deepEqual(knownFolders(channels), ['/Users/dev/alpha', 'C:\\work\\beta', '/Users/dev/zeta']);
});

test('hasAnyLimitRing detects limit-reporting signed-in or previously connected providers', () => {
  assert.equal(hasAnyLimitRing([{tellsLimits: false, signedIn: true, wasConnected: true}]), false);
  assert.equal(hasAnyLimitRing([{tellsLimits: true, signedIn: false, wasConnected: false}]), false);
  assert.equal(hasAnyLimitRing([{tellsLimits: true, signedIn: false, wasConnected: true}]), true);
  assert.equal(hasAnyLimitRing([{tellsLimits: true, signedIn: true, wasConnected: false}]), true);
});

test('limitRingColor returns brand or text ink below threshold and danger at/above threshold', () => {
  const palette = {danger: 'red', text: 'black', claude: 'orange', antigravityRing: 'blue'};
  assert.equal(limitRingColor('claude', 50, palette), palette.claude);
  assert.equal(limitRingColor('antigravity', 89.9, palette), palette.antigravityRing);
  assert.equal(limitRingColor('codex', 40, palette), palette.text);
  assert.equal(limitRingColor('claude', LIMIT_NEARLY_USED, palette), palette.danger);
  assert.equal(limitRingColor('codex', 100, palette), palette.danger);
});

test('modelEffortOptions prepends Default once when a model exposes efforts', () => {
  assert.deepEqual(modelEffortOptions([]), []);
  assert.deepEqual(modelEffortOptions(['low', 'high']), ['default', 'low', 'high']);
  assert.deepEqual(modelEffortOptions(['default', 'medium', 'high']), ['default', 'medium', 'high']);
});
