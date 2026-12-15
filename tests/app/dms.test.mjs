import assert from 'node:assert/strict';
import test from 'node:test';
import {chatGroups, dmModels, latestDm, modelDot} from '../../packages/app/src/dms.ts';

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
});

test('a model\'s row opens its newest chat, and shows its most pressing dot', () => {
  const opus = seat('claude', 'opus');
  const chats = [
    dm('a', opus, {createdAt: 1, repliedAt: 5}),
    dm('b', opus, {createdAt: 7, working: true}),
    dm('c', seat('claude', 'haiku'), {createdAt: 9, waiting: 'question'}),
    {...dm('d', opus, {createdAt: 20}), kind: 'channel'},
  ];
  assert.equal(latestDm(chats, opus).id, 'b');
  assert.equal(latestDm(chats, seat('codex', 'gpt-6.2-sol')), null);
  assert.equal(modelDot(chats, opus), 'working');
  assert.equal(modelDot([...chats, dm('e', opus, {unread: 1})], opus), 'unread');
  assert.equal(modelDot(chats, seat('claude', 'haiku')), 'waiting');
  assert.equal(modelDot(chats, seat('grok', 'grok-4.7')), null);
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
