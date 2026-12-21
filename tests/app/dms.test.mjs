import assert from 'node:assert/strict';
import test from 'node:test';
import {automationTargetChannel, chatGroups, chatsOf, dmModels, latestDm, modelChat, modelDot, modelDots, nextChat, pastChats, phoneDmModels} from '../../packages/app/src/dms.ts';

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

test('a model\'s row never opens a chat an automation made', () => {
  const opus = seat('claude', 'opus');
  const chats = [dm('mine', opus, {createdAt: 1}), dm('nightly', opus, {createdAt: 9, automation: true})];
  assert.equal(latestDm(chats, opus).id, 'mine');
  assert.equal(latestDm([chats[1]], opus), null);
  assert.equal(nextChat(chats, chats[0], new Set()), null);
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

test('an archived chat is never the latest, raises no dot, and is listed apart, newest first', () => {
  const opus = seat('claude', 'opus');
  const chats = [
    dm('old', opus, {createdAt: 1}),
    dm('put-away', opus, {createdAt: 9, unread: 2, archived: true}),
    dm('asking', opus, {createdAt: 5, waiting: 'question', archived: true}),
    dm('haiku', seat('claude', 'haiku'), {createdAt: 3, working: true, archived: true}),
  ];
  assert.equal(latestDm(chats, opus).id, 'old');
  assert.equal(latestDm(chats, seat('claude', 'haiku')), null);
  assert.equal(modelDot(chats, opus), null);
  assert.deepEqual([...modelDots(chats)], []);
  const listed = pastChats(chats.filter(chat => chat.model.model === 'opus'));
  assert.deepEqual(listed.groups.map(group => group.chats.map(chat => chat.id)), [['old']]);
  assert.deepEqual(listed.archived.map(chat => chat.id), ['put-away', 'asking']);
  assert.deepEqual(pastChats([]), {groups: [], archived: []});
});

test('deleting the open chat goes to the newest other one that stays and is not archived, or to none', () => {
  const opus = seat('claude', 'opus');
  const chats = [
    dm('open', opus, {createdAt: 9}),
    dm('older', opus, {createdAt: 2}),
    dm('newer', opus, {createdAt: 6}),
    dm('archived', opus, {createdAt: 8, archived: true}),
    dm('other-model', seat('claude', 'haiku'), {createdAt: 7}),
  ];
  assert.equal(nextChat(chats, chats[0], new Set(['open'])).id, 'newer');
  assert.equal(nextChat(chats, chats[0], new Set(['open', 'newer'])).id, 'older');
  assert.equal(nextChat(chats, chats[0], new Set(['open', 'newer', 'older'])), null);
});

test('the phone lists the sidebar\'s models, then each other model a chat is with, the one last at first', () => {
  const providers = [provider('claude', true, ['opus', 'haiku']), provider('codex', true, ['gpt-6.2-sol'])];
  const chats = [
    dm('a', seat('claude', 'opus'), {createdAt: 9}),
    dm('b', seat('claude', 'haiku'), {createdAt: 1, archived: true}),
    dm('c', seat('grok', 'grok-5'), {createdAt: 2, repliedAt: 20}),
    dm('d', seat('claude', 'haiku'), {createdAt: 3}),
    {...dm('team', seat('claude', 'sonnet')), kind: 'channel', model: null},
  ];
  assert.deepEqual(phoneDmModels([], providers, chats), [seat('claude', 'opus'), seat('codex', 'gpt-6.2-sol'), seat('grok', 'grok-5'), seat('claude', 'haiku')]);
  assert.deepEqual(phoneDmModels([seat('claude', 'haiku')], providers, chats), [seat('claude', 'haiku'), seat('grok', 'grok-5'), seat('claude', 'opus')]);
  assert.deepEqual(chatsOf(chats, seat('claude', 'haiku')).map(chat => chat.id), ['b', 'd']);
});

test('automationTargetChannel opens lastChannelId when live, else falls back to the team channel', () => {
  const haiku = seat('claude', 'haiku');
  const channels = [
    {...dm('team', haiku), kind: 'channel', model: null},
    dm('dm-ran', haiku, {createdAt: 1, repliedAt: 2}),
    dm('dm-newer-unrelated', haiku, {createdAt: 10, repliedAt: 20}),
    dm('dm-archived', haiku, {createdAt: 5, archived: true}),
  ];
  // Opens the exact DM it last ran in, not a newer unrelated DM with the same model.
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: 'dm-ran'}, channels), 'dm-ran');
  // Never ran or fell back to the team -> opens the team channel.
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: null}, channels), 'team');
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: undefined}, channels), 'team');
  // Last DM archived or deleted -> opens the team channel.
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: 'dm-archived'}, channels), 'team');
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: 'dm-gone'}, channels), 'team');
});

test('a model\'s row opens the chat last open with it, while that chat is still one it may open', () => {
  const opus = seat('claude', 'opus');
  const chats = [
    dm('last', opus, {createdAt: 1}),
    dm('newest', opus, {createdAt: 9, repliedAt: 10}),
    dm('put-away', opus, {createdAt: 2, archived: true}),
    dm('nightly', opus, {createdAt: 3, automation: true}),
    dm('moved', seat('claude', 'haiku'), {createdAt: 4}),
  ];
  assert.equal(modelChat(chats, opus, {'claude/opus': 'last'}).id, 'last');
  for (const id of ['gone', 'put-away', 'nightly', 'moved']) assert.equal(modelChat(chats, opus, {'claude/opus': id}).id, 'newest', id);
  assert.equal(modelChat(chats, opus, {}).id, 'newest');
  assert.equal(modelChat(chats, opus, undefined).id, 'newest');
  assert.equal(modelChat([], opus, {'claude/opus': 'last'}), null);
});
