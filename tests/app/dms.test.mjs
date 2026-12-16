import assert from 'node:assert/strict';
import test from 'node:test';
import {chatGroups, dmModels, latestDm, modelDot, modelDots} from '../../packages/app/src/dms.ts';

const provider = (id, signedIn, models) => ({id, name: id, agent: id, cli: id, installed: true, version: '1.0.0', newer: null, signedIn,
  models: models.map(model => ({id: model, label: model, efforts: [], fast: false})),
  install: '', signIn: '', canSignIn: true, busy: null, link: null, needsCode: false, signInCode: null, error: null});
const seat = (provider, model) => ({provider, model, effort: 'default', fast: false});
const dm = (id, model, more = {}) => ({id, kind: 'dm', name: id, folder: null, model: {...model, effort: 'high'}, worktree: false, working: false,
  unread: 0, waiting: null, repliedAt: null, createdAt: 0, ...more});

test('Direct Messages lists the kept models, or else each signed-in CLI\'s first model', () => {
  const providers = [provider('claude', true, ['opus', 'haiku']), provider('codex', false, ['gpt-6.2-sol']), provider('grok', true, []),
    provider('antigravity', true, ['gemini-4-neon'])];
  assert.deepEqual(dmModels([], providers), [seat('claude', 'opus'), seat('antigravity', 'gemini-4-neon')]);
  assert.deepEqual(dmModels([seat('codex', 'gpt-6.2-sol')], providers), [seat('codex', 'gpt-6.2-sol')]);
  assert.deepEqual(dmModels([], []), []);
  // OpenCode on its maker's free models alone is ready too, and offers its first model, not all of them.
  const free = {...provider('opencode', true, ['opencode/big-pickle', 'opencode/deepseek-v4.1-flash-free']), freeOnly: true};
  assert.deepEqual(dmModels([], [free]), [seat('opencode', 'opencode/big-pickle')]);
});

test('a model\'s row opens its newest chat, and shows the dot of its most recent chat with one', () => {
  const opus = seat('claude', 'opus');
  const chats = [
    dm('a', opus, {createdAt: 1, repliedAt: 5, waiting: 'question'}),
    dm('b', opus, {createdAt: 7, working: true}),
    dm('c', seat('claude', 'haiku'), {createdAt: 9, waiting: 'question'}),
    dm('quiet', opus, {createdAt: 12}),
    {...dm('d', opus, {createdAt: 20, unread: 1}), kind: 'channel'},
  ];
  assert.equal(latestDm(chats, opus).id, 'quiet');
  assert.equal(latestDm(chats, seat('codex', 'gpt-6.2-sol')), null);
  // The newer working chat speaks for the row over the older question; a newest chat with no dot is passed over.
  assert.equal(modelDot(chats, opus), 'working');
  // A reply finished in an older chat after the newer one began counts by when it came.
  assert.equal(modelDot([...chats, dm('e', opus, {createdAt: 2, repliedAt: 15, unread: 1})], opus), 'unread');
  assert.equal(modelDot([dm('e', opus, {createdAt: 2, repliedAt: 6, unread: 1}), ...chats], opus), 'working');
  assert.equal(modelDot(chats, seat('claude', 'haiku')), 'waiting');
  assert.equal(modelDot(chats, seat('grok', 'grok-4.7')), null);
  const all = modelDots(chats);
  assert.deepEqual([...all].sort(), [['claude/haiku', 'waiting'], ['claude/opus', 'working']]);
  for (const seen of [opus, seat('claude', 'haiku'), seat('grok', 'grok-4.7')]) {
    assert.equal(all.get(`${seen.provider}/${seen.model}`) ?? null, modelDot(chats, seen));
  }
});

test('past chats group by folder, newest folder and newest chat first', () => {
  const opus = seat('claude', 'opus');
  const groups = chatGroups([
    dm('old-shop', opus, {folder: '/Users/me/Projects/storefront', createdAt: 1}),
    dm('loose', opus, {createdAt: 3}),
    dm('new-shop', opus, {folder: '/Users/me/Projects/storefront', createdAt: 2, repliedAt: 8}),
    dm('trail', opus, {folder: 'C:\\Projects\\trail-app', createdAt: 5}),
  ]);
  assert.deepEqual(groups.map(group => [group.name, group.chats.map(chat => chat.id)]), [
    ['storefront', ['new-shop', 'old-shop']],
    ['trail-app', ['trail']],
    ['No folder', ['loose']],
  ]);
  assert.equal(groups[0].folder, '/Users/me/Projects/storefront');
  assert.deepEqual(chatGroups([]), []);
});
