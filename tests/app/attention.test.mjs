import assert from 'node:assert/strict';
import test from 'node:test';
import {dot, folderInitials, homeNote, homeSections, inFolderOrder, jumpList, nextWaiting, outstanding, readable, since, summary} from '../../packages/app/src/attention.ts';
import {configureDraftSaver, draftOf, draftsVersion, flushDrafts, hasDraft, hydrateDrafts, keepDraft, markDraftCleared, subscribeDrafts} from '../../packages/app/src/drafts.ts';

const workstream = (id, more = {}) => ({id, folderId: 'f1', name: id, team: {agents: []}, working: false, unread: 0, waiting: null, repliedAt: null, ...more});

test('a workstream shows one dot: yellow before blue before grey', () => {
  assert.equal(dot(workstream('a')), null);
  assert.equal(dot(workstream('a', {working: true})), 'working');
  assert.equal(dot(workstream('a', {working: true, unread: 2})), 'unread');
  assert.equal(dot(workstream('a', {unread: 1, waiting: 'question'})), 'waiting');
  assert.equal(dot(workstream('a', {working: true, waiting: 'stopped'})), 'waiting');
});

test('a folder and the logo show yellow or blue, never grey', () => {
  assert.equal(summary([workstream('a', {working: true})]), null);
  assert.equal(summary([workstream('a', {working: true}), workstream('b', {unread: 1})]), 'unread');
  assert.equal(summary([workstream('a', {unread: 1}), workstream('b', {waiting: 'stopped'})]), 'waiting');
  assert.equal(summary([]), null);
});

test('reading clears blue, but a question or a stop stays until the person writes', () => {
  assert.equal(readable(workstream('a', {unread: 1})), true);
  assert.equal(readable(workstream('a', {unread: 1, waiting: 'question'})), false);
  assert.equal(readable(workstream('a', {waiting: 'stopped'})), false);
  assert.equal(readable(workstream('a', {working: true})), false);
  assert.equal(outstanding(workstream('a', {waiting: 'question'})), true);
  assert.equal(outstanding(workstream('a', {working: true})), false);
});

test('Home lists what waits, what is unread, what works and what is recent, each workstream once', () => {
  const list = [
    workstream('old-unread', {unread: 1, repliedAt: 100}),
    workstream('quiet', {repliedAt: 900}),
    workstream('never', {}),
    workstream('old-question', {waiting: 'question', repliedAt: 200}),
    workstream('new-unread', {unread: 3, repliedAt: 800}),
    workstream('working', {working: true, repliedAt: 950}),
    workstream('working-unread', {working: true, unread: 1, repliedAt: 50}),
    workstream('older-quiet', {repliedAt: 300}),
    workstream('new-stop', {waiting: 'stopped', unread: 1, repliedAt: 700}),
  ];
  assert.deepEqual(homeSections(list).map(section => [section.title, section.workstreams.map(item => item.id)]), [
    ['Needs you', ['new-stop', 'old-question']],
    ['Unread', ['new-unread', 'old-unread', 'working-unread']],
    ['Working', ['working']],
    ['Recent', ['quiet', 'older-quiet']],
  ]);
  // A list with nothing in it is left out, and Recent goes back six workstreams.
  assert.deepEqual(homeSections([workstream('never')]), []);
  const many = Array.from({length: 9}, (_, index) => workstream(`w${index}`, {repliedAt: index + 1}));
  assert.deepEqual(homeSections(many).map(section => [section.id, section.workstreams.map(item => item.id)]),
    [['recent', ['w8', 'w7', 'w6', 'w5', 'w4', 'w3']]]);
});

test('a row of Home says why a workstream waits, or that its changes are still to be placed', () => {
  assert.equal(homeNote(workstream('a')), null);
  assert.equal(homeNote(workstream('a', {waiting: 'question'})), 'Question');
  assert.equal(homeNote(workstream('a', {waiting: 'stopped', landing: {status: 'ready'}})), 'Stopped');
  assert.equal(homeNote(workstream('a', {landing: {status: 'ready'}})), 'Changes ready');
  assert.equal(homeNote(workstream('a', {landing: {status: 'conflict'}})), 'Conflict');
  assert.equal(homeNote(workstream('a', {landing: {status: 'appliedLocal'}})), null);
});

test('the next waiting workstream goes round every folder in the rail order, skipping the open one', () => {
  const folders = [{id: 'f1'}, {id: 'f2'}];
  const list = inFolderOrder(folders, [
    workstream('b1', {folderId: 'f2', waiting: 'question'}),
    workstream('a1', {folderId: 'f1'}),
    workstream('a2', {folderId: 'f1', waiting: 'stopped'}),
    workstream('a3', {folderId: 'f1', unread: 1}),
    workstream('c1', {folderId: 'gone', waiting: 'question'}),
  ]);
  assert.deepEqual(list.map(item => item.id), ['a1', 'a2', 'a3', 'b1']);
  assert.equal(nextWaiting(list, 'a1', 1).id, 'a2');
  assert.equal(nextWaiting(list, 'a2', 1).id, 'b1');
  assert.equal(nextWaiting(list, 'b1', 1).id, 'a2');
  assert.equal(nextWaiting(list, 'a1', -1).id, 'b1');
  assert.equal(nextWaiting(list, null, 1).id, 'a2');
  assert.equal(nextWaiting(list, null, -1).id, 'b1');
  assert.equal(nextWaiting(list.slice(0, 2), 'a2', 1), null);
  assert.equal(nextWaiting([], null, 1), null);
});

test('⌘K lists every folder’s workstreams in rail order, found by their name or their folder’s', () => {
  const folders = [{id: 'f1', name: 'umbratic'}, {id: 'f2', name: 'Payments-API'}];
  const list = [
    workstream('Refunds', {folderId: 'f2'}),
    workstream('Release 0.2', {folderId: 'f1'}),
    workstream('Docs pass', {folderId: 'f1'}),
  ];
  const names = query => jumpList(folders, list, query).map(item => item.name);
  assert.deepEqual(names(''), ['Release 0.2', 'Docs pass', 'Refunds']);
  assert.deepEqual(names('  RE '), ['Release 0.2', 'Refunds']);
  assert.deepEqual(names('payments'), ['Refunds']);
  assert.deepEqual(names('nothing'), []);
});

test('a folder square takes the first letters of two words, or two letters of one', () => {
  assert.equal(folderInitials('umbratic'), 'Um');
  assert.equal(folderInitials('marketing-site'), 'MS');
  assert.equal(folderInitials('payments_api v2'), 'PA');
  assert.equal(folderInitials('.dotfiles'), 'Do');
  assert.equal(folderInitials('été'), 'Ét');
  assert.equal(folderInitials('x'), 'X');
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

    // Removing a workstream from liveIds prunes its draft.
    hydrateDrafts({}, new Set(['a']));
    assert.equal(draftOf('b'), '');
  } finally {
    configureDraftSaver(null);
  }
});
