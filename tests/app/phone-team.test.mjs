import assert from 'node:assert/strict';
import test from 'node:test';
import {MOST_WORKERS} from '../../packages/app/src/team.ts';
import {
  addWorkerSeat,
  hasAnyLimitRing,
  knownFolders,
  LIMIT_NEARLY_USED,
  limitRingColor,
  modelEffortOptions,
  pruneScreens,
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

test('pruneScreens drops gone projects, gone chats, and dependent model pickers', () => {
  const live = [
    {kind: 'project', projectId: 'p1'},
    {kind: 'chat'},
    {kind: 'team', channelId: 'c1'},
    {kind: 'model'},
  ];
  // Returns the same reference when everything is still live.
  assert.equal(pruneScreens(live, {
    projectIds: new Set(['p1']),
    channelIds: new Set(['c1']),
    automationIds: new Set(['a1']),
    hasOpenChannel: true,
    creatingChat: false,
  }), live);

  // Project removed under an open chat drops only the project screen.
  assert.deepEqual(pruneScreens([{kind: 'project', projectId: 'p1'}, {kind: 'chat'}], {
    projectIds: new Set(['p2']),
    channelIds: new Set(['c2']),
    automationIds: new Set(['a1']),
    hasOpenChannel: true,
    creatingChat: false,
  }), [{kind: 'chat'}]);

  // Chat creation keeps the chat screen while in flight, and drops it if creation fails.
  const creating = [{kind: 'project', projectId: 'p1'}, {kind: 'chat'}];
  assert.equal(pruneScreens(creating, {
    projectIds: new Set(['p1']),
    channelIds: new Set(),
    automationIds: new Set(['a1']),
    hasOpenChannel: false,
    creatingChat: true,
  }), creating);
  assert.deepEqual(pruneScreens(creating, {
    projectIds: new Set(['p1']),
    channelIds: new Set(),
    automationIds: new Set(['a1']),
    hasOpenChannel: false,
    creatingChat: false,
  }), [{kind: 'project', projectId: 'p1'}]);

  // Removing a channel drops its team/task screens and any model picker opened over them.
  assert.deepEqual(pruneScreens(live, {
    projectIds: new Set(['p1']),
    channelIds: new Set(['c2']),
    automationIds: new Set(['a1']),
    hasOpenChannel: true,
    creatingChat: false,
  }), [{kind: 'project', projectId: 'p1'}, {kind: 'chat'}]);

  // Removing the last project and chat leaves an empty stack (Home).
  assert.deepEqual(pruneScreens(live, {
    projectIds: new Set(),
    channelIds: new Set(),
    automationIds: new Set(['a1']),
    hasOpenChannel: false,
    creatingChat: false,
  }), []);

  // An automation deleted on the computer drops its editor and the model picker over it.
  assert.deepEqual(pruneScreens([{kind: 'board'}, {kind: 'automation', automationId: 'a2'}, {kind: 'model'}], {
    projectIds: new Set(),
    channelIds: new Set(),
    automationIds: new Set(['a1']),
    hasOpenChannel: false,
    creatingChat: false,
  }), [{kind: 'board'}]);

  // Dropping a project also drops its dmChats screen.
  assert.deepEqual(pruneScreens([{kind: 'project', projectId: 'p1'}, {kind: 'dmChats', projectId: 'p1'}], {
    projectIds: new Set(['p2']),
    channelIds: new Set(),
    automationIds: new Set(['a1']),
    hasOpenChannel: false,
    creatingChat: false,
  }), []);
});

test('removeDmModel removes only the matching provider and model', () => {
  const list = [
    {provider: 'claude', model: 'opus', effort: 'default', fast: false},
    {provider: 'codex', model: 'gpt', effort: 'default', fast: false},
  ];
  assert.deepEqual(removeDmModel(list, {provider: 'claude', model: 'opus'}), [list[1]]);
});
