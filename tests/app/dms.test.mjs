import assert from 'node:assert/strict';
import test from 'node:test';
import {chatsWith, dmLastChatKey, dmModels, latestDm, modelChat, modelDots, nextModelChat, pastModelChats} from '../../packages/app/src/dms.js';

const provider = (id, signedIn, models) => ({
  id, name: id, agent: id, cli: id, installed: true, version: null, newer: null, signedIn, freeOnly: false, wasConnected: signedIn,
  models: models.map((m, i) => ({id: m, label: m, efforts: [], fast: false, default: i === 0})),
  install: '', signIn: '', canSignIn: true, canSignOut: true, account: null, planLink: null, busy: null, link: null, needsCode: false, signInCode: null, error: null, limits: [], tellsLimits: false, goal: null, limitedUntil: null,
});

const dm = (id, projectId, providerId, model, extra = {}) => ({
  id, projectId, kind: 'dm', name: id, folder: null, extraFolders: [],
  model: {provider: providerId, model, effort: 'default', fast: false},
  worktree: false, working: false, queued: [], sent: [], read: [], sendNow: false, unread: 0,
  waiting: null, question: null, asking: null, repliedAt: null, pausedUntil: null, pausedBy: [],
  autoContinue: true, archived: false, createdAt: 1, ...extra,
});

test('dmModels uses saved list or falls back to each signed-in CLI default model', () => {
  const providers = [
    provider('claude', true, ['opus', 'sonnet']),
    provider('codex', false, ['gpt']),
    provider('antigravity', true, ['neon']),
  ];
  assert.deepEqual(dmModels([], providers).map(s => `${s.provider}/${s.model}`), ['claude/opus', 'antigravity/neon']);
  const kept = [{provider: 'claude', model: 'sonnet', effort: 'default', fast: false}];
  assert.deepEqual(dmModels(kept, providers), kept);
});

test('Direct Messages helpers scope chats, dots, last open chat, and next chat per project', () => {
  const seat = {provider: 'claude', model: 'opus'};
  const channels = [
    dm('a1', 'p1', 'claude', 'opus', {createdAt: 10, repliedAt: 20}),
    dm('a2', 'p1', 'claude', 'opus', {createdAt: 30, repliedAt: 40, unread: 1}),
    dm('aAuto', 'p1', 'claude', 'opus', {createdAt: 50, repliedAt: 60, automation: true}),
    dm('aArch', 'p1', 'claude', 'opus', {createdAt: 70, repliedAt: 80, archived: true}),
    dm('b1', 'p2', 'claude', 'opus', {createdAt: 90, repliedAt: 100, waiting: 'question'}),
  ];

  assert.equal(chatsWith(channels[0], seat, 'p1'), true);
  assert.equal(chatsWith(channels[4], seat, 'p1'), false);
  assert.equal(latestDm(channels, seat, 'p1')?.id, 'a2');
  assert.equal(latestDm(channels, seat, 'p2')?.id, 'b1');

  const lastChats = {[dmLastChatKey('p1', seat)]: 'a1'};
  assert.equal(modelChat(channels, seat, 'p1', lastChats)?.id, 'a1');
  assert.equal(modelChat(channels, seat, 'p1', {[dmLastChatKey('p1', seat)]: 'aArch'})?.id, 'a2');
  assert.equal(modelChat(channels, seat, 'p2', lastChats)?.id, 'b1');
  // An automation's chat opens again only when it is the one last open.
  assert.equal(modelChat(channels, seat, 'p1', {[dmLastChatKey('p1', seat)]: 'aAuto'})?.id, 'aAuto');
  assert.equal(modelChat(channels, seat, 'p1', {})?.id, 'a2');

  assert.equal(modelDots(channels, 'p1').get('claude/opus'), 'unread');
  assert.equal(modelDots(channels, 'p2').get('claude/opus'), 'waiting');

  const past = pastModelChats(channels, seat, 'p1');
  assert.deepEqual(past.active.map(c => c.id), ['aAuto', 'a2', 'a1']);
  assert.deepEqual(past.archived.map(c => c.id), ['aArch']);

  assert.equal(nextModelChat(channels, channels[1], new Set(['a2']))?.id, 'aAuto');
  assert.equal(nextModelChat(channels, channels[4], new Set(['b1'])), null);
});
