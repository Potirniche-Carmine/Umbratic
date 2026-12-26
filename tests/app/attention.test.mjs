import assert from 'node:assert/strict';
import test from 'node:test';
import {dot, jumpList, nextWaiting, outstanding, readable, sidebarOrder, since, staysAwake, summary} from '../../packages/app/src/attention.ts';
import {configureDraftSaver, draftOf, draftsVersion, flushDrafts, hasDraft, hydrateDrafts, keepDraft, markDraftCleared, subscribeDrafts} from '../../packages/app/src/drafts.ts';

const project = (id, name = id) => ({id, name, folder: null, extraFolders: [], seed: id, picture: null, createdAt: 0});
const channel = (id, more = {}) => ({id, projectId: 'p1', kind: 'channel', name: id, folder: null, extraFolders: [], model: null, worktree: true, working: false, unread: 0, waiting: null,
  repliedAt: null, archived: false, createdAt: 0, ...more});
const dm = (id, more = {}) => channel(id, {kind: 'dm', worktree: false, model: {provider: 'claude', model: 'opus', effort: 'default', fast: false}, ...more});

test('a channel shows one dot: yellow before blue before grey', () => {
  assert.equal(dot(channel('a')), null);
  assert.equal(dot(channel('a', {working: true})), 'working');
  assert.equal(dot(channel('a', {tasksPaused: true})), 'working');
  assert.equal(dot(channel('a', {tasksPaused: true, unread: 1})), 'unread');
  assert.equal(dot(channel('a', {tasksPaused: true, waiting: 'question'})), 'waiting');
  assert.equal(dot(channel('a', {working: true, unread: 2})), 'unread');
  assert.equal(dot(channel('a', {unread: 1, waiting: 'question'})), 'waiting');
  assert.equal(dot(channel('a', {working: true, waiting: 'stopped'})), 'waiting');
  assert.equal(summary([channel('a', {tasksPaused: true})]), null);
  assert.equal(staysAwake('working', [channel('a', {tasksPaused: true})]), false);
});

test('Home shows yellow or blue, never grey', () => {
  assert.equal(summary([channel('a', {working: true})]), null);
  assert.equal(summary([channel('a', {working: true}), dm('b', {unread: 1})]), 'unread');
  assert.equal(summary([channel('a', {unread: 1}), channel('b', {waiting: 'stopped'})]), 'waiting');
  assert.equal(summary([]), null);
});

test('reading clears blue, but a question or a stop stays until the person writes', () => {
  assert.equal(readable(channel('a', {unread: 1})), true);
  assert.equal(readable(channel('a', {unread: 1, waiting: 'question'})), false);
  assert.equal(readable(channel('a', {waiting: 'stopped'})), false);
  assert.equal(readable(channel('a', {working: true})), false);
  assert.equal(outstanding(channel('a', {waiting: 'question'})), true);
  assert.equal(outstanding(channel('a', {working: true})), false);
});

test('the next waiting one goes round projects in order, team chats newest first then direct chats newest first, skipping the open one', () => {
  const projects = [project('p1', 'Alpha'), project('p2', 'Beta')];
  const list = sidebarOrder([
    dm('d-old', {projectId: 'p1', waiting: 'question', repliedAt: 10}),
    channel('a1', {projectId: 'p1', createdAt: 30}),
    channel('a2', {projectId: 'p1', waiting: 'stopped', createdAt: 20}),
    dm('d-new', {projectId: 'p1', repliedAt: 90}),
    channel('b1', {projectId: 'p2', unread: 1, createdAt: 50}),
  ], projects);
  assert.deepEqual(list.map(item => item.id), ['a1', 'a2', 'd-new', 'd-old', 'b1']);
  assert.equal(nextWaiting(list, 'a1', 1).id, 'a2');
  assert.equal(nextWaiting(list, 'a2', 1).id, 'd-old');
  assert.equal(nextWaiting(list, 'd-old', 1).id, 'a2');
  assert.equal(nextWaiting(list, 'a1', -1).id, 'd-old');
  assert.equal(nextWaiting(list, null, 1).id, 'a2');
  assert.equal(nextWaiting(list, null, -1).id, 'd-old');
  assert.equal(nextWaiting(list.slice(0, 2), 'a2', 1), null);
  assert.equal(nextWaiting([], null, 1), null);
});

test('⌘K lists chats in the sidebar’s order, found by name, project name, folder or a direct chat’s model', () => {
  const projects = [project('p1', 'Umbratic'), project('p2', 'Payments')];
  const list = [
    dm('Rounding', {projectId: 'p2', folder: '/Users/you/Projects/storefront', repliedAt: 5}),
    channel('Release 0.2', {projectId: 'p1', folder: '/Users/you/Projects/umbratic', createdAt: 10}),
    channel('Refunds', {projectId: 'p2', folder: '/Users/you/Projects/payments-api', createdAt: 20}),
  ];
  const names = query => jumpList(list, projects, query, item => (item.model ? 'Claude Opus 5.5' : '')).map(item => item.name);
  assert.deepEqual(names(''), ['Release 0.2', 'Refunds', 'Rounding']);
  assert.deepEqual(names('  REFU '), ['Refunds']);
  assert.deepEqual(names('payments'), ['Refunds', 'Rounding']);
  assert.deepEqual(names('umbratic'), ['Release 0.2']);
  assert.deepEqual(names('store'), ['Rounding']);
  assert.deepEqual(names('opus'), ['Rounding']);
  assert.deepEqual(names('nothing'), []);
});

test('a time is said as briefly as a row has room for', () => {
  const now = 1_900_000_000_000;
  const minute = 60_000;
  assert.deepEqual([0, 0.5, 4, 59, 60, 23 * 60, 24 * 60, 6 * 24 * 60, 15 * 24 * 60].map(ago => since(now - ago * minute, now)),
    ['now', 'now', '4m', '59m', '1h', '23h', '1d', '6d', '2w']);
  assert.equal(since(now + minute, now), 'now');
});

test('a draft is kept in memory, and only gaining or losing one is told', () => {
  let told = 0;
  const stop = subscribeDrafts(() => { told += 1; });
  const before = draftsVersion();
  keepDraft('w1', 'Half a thought');
  keepDraft('w1', 'Half a thought, more');
  assert.equal(told, 1);
  assert.equal(hasDraft('w1'), true);
  assert.equal(draftOf('w1'), 'Half a thought, more');
  keepDraft('w1', '  ');
  assert.equal(hasDraft('w1'), false);
  assert.equal(draftOf('w1'), '  ');
  keepDraft('w1', '');
  assert.equal(draftOf('w1'), '');
  assert.equal(told, 2);
  assert.equal(draftsVersion(), before + 2);
  stop();
  keepDraft('w2', 'Unheard');
  assert.equal(told, 2);
});

test('draft persistence coalesces edits, skips unchanged writes, and preserves unsaved local drafts on hydrate', async () => {
  const writes = [];
  configureDraftSaver((id, body) => { writes.push({id, body}); });
  try {
    hydrateDrafts({a: 'Saved before restart', b: 'Also saved'}, new Set(['a', 'b']));
    assert.equal(draftOf('a'), 'Saved before restart');
    assert.equal(draftOf('b'), 'Also saved');
    assert.equal(writes.length, 0);

    // Re-keeping the exact hydrated value does not mark dirty or write to SQLite.
    keepDraft('a', 'Saved before restart');
    await flushDrafts();
    assert.equal(writes.length, 0);

    // Rapid edits coalesce into one write on flush.
    keepDraft('a', 'One');
    keepDraft('a', 'One two');
    keepDraft('a', 'One two three');
    // Re-hydrating before flush must not clobber the unsaved local edit.
    hydrateDrafts({a: 'Saved before restart', b: 'Also saved'}, new Set(['a', 'b']));
    assert.equal(draftOf('a'), 'One two three');
    await flushDrafts();
    assert.deepEqual(writes, [{id: 'a', body: 'One two three'}]);

    // Clearing via markDraftCleared avoids an extra setDraft write on send.
    markDraftCleared('a');
    assert.equal(draftOf('a'), '');
    keepDraft('a', '');
    await flushDrafts();
    assert.equal(writes.length, 1);

    // Removing a channel from liveIds prunes its draft.
    hydrateDrafts({}, new Set(['a']));
    assert.equal(draftOf('b'), '');
  } finally {
    configureDraftSaver(null);
  }
});

test('an archived chat of either kind raises no dot on the Board, and is left out of the sidebar\'s order and ⌘K', () => {
  const projects = [project('p1', 'Main')];
  assert.equal(summary([dm('a', {unread: 1, archived: true}), channel('b', {waiting: 'question', archived: true})]), null);
  assert.equal(summary([dm('a', {waiting: 'question', archived: true}), dm('b', {unread: 1})]), 'unread');
  const list = [
    channel('c'),
    channel('c-away', {waiting: 'question', archived: true}),
    dm('kept', {createdAt: 1}),
    dm('away', {createdAt: 2, waiting: 'question', archived: true}),
  ];
  assert.deepEqual(sidebarOrder(list, projects).map(item => item.id), ['c', 'kept']);
  assert.deepEqual(jumpList(list, projects, 'away').map(item => item.id), []);
  assert.equal(nextWaiting(sidebarOrder(list, projects), null, 1), null);
});

test('the computer stays awake always, or while working only as long as an agent on it works', () => {
  const idle = [channel('a'), channel('b')];
  const busy = [channel('a'), channel('b', {working: true})];
  assert.equal(staysAwake('off', busy), false);
  assert.equal(staysAwake('always', idle), true);
  assert.equal(staysAwake('always', undefined), true);
  assert.equal(staysAwake('working', busy), true);
  assert.equal(staysAwake('working', idle), false);
  assert.equal(staysAwake('working', undefined), false);
});
