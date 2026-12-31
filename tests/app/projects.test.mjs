import assert from 'node:assert/strict';
import test from 'node:test';
import {archivable, automationTargetChannel, chatAfter, chatModelName, fallbackChat, folderName, lastAt, projectChat, projectChats, projectDot} from '../../packages/app/src/projects.ts';

const provider = (id, name, models) => ({
  id, name, agent: name, cli: id, installed: true, version: '1.0.0', newer: null, signedIn: true,
  models: models.map(model => (typeof model === 'string' ? {id: model, label: model, efforts: [], fast: false} : {efforts: [], fast: false, ...model})),
  install: '', signIn: '', canSignIn: true, busy: null, link: null, needsCode: false, signInCode: null, error: null,
});
const seat = (provider, model) => ({provider, model, effort: 'default', fast: false});
const chat = (id, projectId, more = {}) => ({
  id, projectId, kind: 'channel', name: id, folder: null, extraFolders: [], model: null, worktree: true, working: false,
  unread: 0, waiting: null, repliedAt: null, archived: false, createdAt: 0, ...more,
});
const direct = (id, projectId, model, more = {}) => chat(id, projectId, {kind: 'dm', worktree: false, model: {...model, effort: 'high'}, ...more});

test('lastAt uses repliedAt when present, else createdAt', () => {
  assert.equal(lastAt(chat('a', 'p1', {createdAt: 10, repliedAt: null})), 10);
  assert.equal(lastAt(chat('b', 'p1', {createdAt: 10, repliedAt: 25})), 25);
});

test('folderName returns the last segment of POSIX and Windows paths', () => {
  assert.equal(folderName('/Users/me/Projects/storefront'), 'storefront');
  assert.equal(folderName('/Users/me/Projects/storefront/'), 'storefront');
  assert.equal(folderName('C:\\Projects\\trail-app'), 'trail-app');
  assert.equal(folderName('/'), '/');
});

test('projectChats splits a project\'s chats into team, direct, and archived, each newest first', () => {
  const opus = seat('claude', 'opus');
  const channels = [
    chat('t-old', 'p1', {createdAt: 1}),
    chat('t-new', 'p1', {createdAt: 2, repliedAt: 20}),
    chat('t-arch', 'p1', {createdAt: 30, archived: true}),
    direct('d-old', 'p1', opus, {createdAt: 5}),
    direct('d-new', 'p1', opus, {createdAt: 3, repliedAt: 15}),
    direct('d-arch', 'p1', opus, {createdAt: 40, archived: true}),
    chat('other-proj', 'p2', {createdAt: 100}),
  ];
  const grouped = projectChats(channels, 'p1');
  assert.deepEqual(grouped.chats.map(item => item.id), ['t-new', 't-old']);
  assert.deepEqual(grouped.direct.map(item => item.id), ['d-new', 'd-old']);
  assert.deepEqual(grouped.archived.map(item => item.id), ['d-arch', 't-arch']);
  assert.deepEqual(projectChats(channels, 'missing'), {chats: [], direct: [], archived: []});
});

test('projectDot returns the most pressing dot of non-archived chats in the project', () => {
  const opus = seat('claude', 'opus');
  assert.equal(projectDot([], 'p1'), null);
  assert.equal(projectDot([
    chat('a', 'p1', {working: true}),
    direct('b', 'p1', opus, {archived: true, waiting: 'question'}),
    chat('c', 'p2', {waiting: 'question'}),
  ], 'p1'), 'working');
  assert.equal(projectDot([
    chat('a', 'p1', {working: true}),
    direct('b', 'p1', opus, {unread: 1}),
  ], 'p1'), 'unread');
  assert.equal(projectDot([
    chat('a', 'p1', {unread: 2}),
    direct('b', 'p1', opus, {waiting: 'question'}),
  ], 'p1'), 'waiting');
  assert.equal(projectDot([
    chat('a', 'p1', {archived: true, unread: 1}),
    direct('b', 'p1', opus, {archived: true, working: true}),
  ], 'p1'), null);
});

test('projectChat opens lastChats[projectId] when live in the project, else newest non-automation, else newest, else null', () => {
  const opus = seat('claude', 'opus');
  const channels = [
    chat('last', 'p1', {createdAt: 1}),
    direct('newest', 'p1', opus, {createdAt: 10, repliedAt: 20}),
    direct('auto', 'p1', opus, {createdAt: 30, automation: true}),
    chat('arch', 'p1', {createdAt: 50, archived: true}),
    chat('other', 'p2', {createdAt: 90}),
  ];
  assert.equal(projectChat(channels, 'p1', {p1: 'last'})?.id, 'last');
  // Archived, missing, or belonging to another project falls back to newest non-automation chat.
  for (const id of ['arch', 'gone', 'other']) {
    assert.equal(projectChat(channels, 'p1', {p1: id})?.id, 'newest', id);
  }
  assert.equal(projectChat(channels, 'p1', {})?.id, 'newest');
  assert.equal(projectChat(channels, 'p1', undefined)?.id, 'newest');
  // When only automation chats exist (and are not archived), falls back to the newest automation chat.
  assert.equal(projectChat([channels[2], channels[3]], 'p1', {})?.id, 'auto');
  // When none exist or all are archived, returns null.
  assert.equal(projectChat([channels[3]], 'p1', {p1: 'arch'}), null);
  assert.equal(projectChat([], 'p1', {}), null);
});

test('chatAfter picks the newest other chat in the same project, preferring the same kind, skipping archived and gone', () => {
  const opus = seat('claude', 'opus');
  const openTeam = chat('open', 'p1', {createdAt: 50});
  const channels = [
    openTeam,
    chat('team-old', 'p1', {createdAt: 10}),
    chat('team-new', 'p1', {createdAt: 20, repliedAt: 30}),
    chat('team-arch', 'p1', {createdAt: 99, archived: true}),
    direct('dm-new', 'p1', opus, {createdAt: 80}),
    chat('other-proj', 'p2', {createdAt: 100}),
  ];
  assert.equal(chatAfter(channels, openTeam, new Set(['open']))?.id, 'team-new');
  assert.equal(chatAfter(channels, openTeam, new Set(['open', 'team-new']))?.id, 'team-old');
  // When no same-kind chat remains, falls back to the other kind in the same project.
  assert.equal(chatAfter(channels, openTeam, new Set(['open', 'team-new', 'team-old']))?.id, 'dm-new');
  // When nothing remains in the project, returns null (never jumps to another project).
  assert.equal(chatAfter(channels, openTeam, new Set(['open', 'team-new', 'team-old', 'dm-new'])), null);
});

test('fallbackChat stays in the removed chat\'s project first, else non-archived current or first non-archived, never archived', () => {
  const opus = seat('claude', 'opus');
  const openTeam = chat('open', 'p1', {createdAt: 50});
  const remaining = [
    chat('p1-old', 'p1', {createdAt: 10}),
    chat('p1-new', 'p1', {createdAt: 20, repliedAt: 40}),
    chat('p1-arch', 'p1', {createdAt: 99, archived: true}),
    direct('p1-dm', 'p1', opus, {createdAt: 80}),
    chat('p2-cur', 'p2', {createdAt: 100}),
  ];
  // Prefers another chat in the same project over engine's `current` in another project.
  assert.equal(fallbackChat(remaining, 'p2-cur', openTeam), 'p1-new');
  // Falls back to the other kind in the same project before jumping to another project.
  assert.equal(fallbackChat([remaining[2], remaining[3], remaining[4]], 'p2-cur', openTeam), 'p1-dm');
  // When no non-archived chat remains in the same project, uses non-archived `current`.
  assert.equal(fallbackChat([remaining[2], remaining[4]], 'p2-cur', openTeam), 'p2-cur');
  // Never picks an archived `current` or falls back to an archived chat.
  assert.equal(fallbackChat([remaining[2], remaining[3]], 'p1-arch', null), 'p1-dm');
  assert.equal(fallbackChat([remaining[2]], 'p1-arch', openTeam), null);
  assert.equal(fallbackChat([remaining[2]], null, null), null);
  assert.equal(fallbackChat([], null, openTeam), null);
});

test('chatModelName names a direct chat\'s model and returns empty string for a team chat', () => {
  const providers = [
    provider('claude', 'Claude Code', [{id: 'opus', label: 'Opus 5.5'}]),
    provider('codex', 'Codex', [{id: 'gpt-6.2-sol', label: 'GPT-6.2 Sol'}]),
  ];
  assert.equal(chatModelName(chat('team', 'p1'), providers), '');
  assert.equal(chatModelName(direct('d1', 'p1', seat('claude', 'opus')), providers), 'Claude Opus 5.5');
  assert.equal(chatModelName(direct('d2', 'p1', seat('codex', 'gpt-6.2-sol')), providers), 'GPT-6.2 Sol');
});

test('automationTargetChannel opens lastChannelId when live, else falls back to the team chat', () => {
  const haiku = seat('claude', 'haiku');
  const channels = [
    chat('team', 'p1'),
    direct('dm-ran', 'p1', haiku, {createdAt: 1, repliedAt: 2}),
    direct('dm-newer-unrelated', 'p1', haiku, {createdAt: 10, repliedAt: 20}),
    direct('dm-archived', 'p1', haiku, {createdAt: 5, archived: true}),
  ];
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: 'dm-ran'}, channels), 'dm-ran');
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: null}, channels), 'team');
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: undefined}, channels), 'team');
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: 'dm-archived'}, channels), 'team');
  assert.equal(automationTargetChannel({channelId: 'team', lastChannelId: 'dm-gone'}, channels), 'team');
});

test('archiving all of a project leaves what is working, waiting or automated', () => {
  const chats = [chat('idle', 'p1'), chat('busy', 'p1', {working: true}), chat('asks', 'p1', {waiting: 'question'}), chat('timed', 'p1'),
    chat('gone', 'p1', {archived: true}), chat('other', 'p2'), direct('dm', 'p1', seat('claude', 'opus'))];
  assert.deepEqual(archivable(chats, [{channelId: 'timed'}], 'p1'), ['idle', 'dm']);
});
