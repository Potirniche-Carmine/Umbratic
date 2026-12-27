import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ARCHIVE_DELETE_MS,
  archivedGroups,
  autoArchiveCaption,
  autoArchiveLabel,
  daysUntilDelete,
  deletedInLabel,
  flattenArchivedGroups,
} from '../../packages/app/src/archive.ts';

const DAY = 24 * 60 * 60 * 1000;
const project = (id, name) => ({id, name, folder: null, extraFolders: [], seed: id, picture: null, notes: ''});
const chat = (id, projectId, more = {}) => ({
  id, projectId, kind: 'channel', name: id, folder: null, extraFolders: [], model: null, worktree: false, working: false,
  unread: 0, waiting: null, repliedAt: null, archived: true, archivedAt: null, createdAt: 0, ...more,
});

test('daysUntilDelete and deletedInLabel compute remaining days and handle missing or due timestamps', () => {
  const now = 1_700_000_000_000;
  assert.equal(daysUntilDelete(null, now), null);
  assert.equal(daysUntilDelete(undefined, now), null);
  assert.equal(deletedInLabel(null, now), null);

  assert.equal(daysUntilDelete(now - 18 * DAY, now), 12);
  assert.equal(deletedInLabel(now - 18 * DAY, now), 'Deleted in 12 days');

  assert.equal(daysUntilDelete(now - 29.2 * DAY, now), 1);
  assert.equal(deletedInLabel(now - 29.2 * DAY, now), 'Deleted in 1 day');

  assert.equal(daysUntilDelete(now - ARCHIVE_DELETE_MS, now), 0);
  assert.equal(deletedInLabel(now - ARCHIVE_DELETE_MS, now), 'Deleted today');
  // Kept past its day: it has work saved nowhere else.
  assert.equal(deletedInLabel(now - 40 * DAY, now), null);
});

test('archivedGroups puts open project first, skips non-archived chats, and sorts newest archived first', () => {
  const projects = [project('p1', 'Alpha'), project('p2', 'Beta'), project('p3', 'Gamma')];
  const channels = [
    chat('a-live', 'p1', {archived: false, createdAt: 999}),
    chat('a-old', 'p1', {name: 'Old Alpha', archivedAt: 100}),
    chat('a-new', 'p1', {name: 'New Alpha', archivedAt: 300}),
    chat('b-dm', 'p2', {kind: 'dm', name: 'Beta DM', archivedAt: 200}),
    chat('b-fallback', 'p2', {name: 'Beta Fallback', archivedAt: null, repliedAt: 500}),
    chat('orphan', 'p-missing', {name: 'Orphan', archivedAt: 50}),
  ];
  const groups = archivedGroups(channels, projects, 'p2');
  assert.deepEqual(groups.map(group => group.projectId), ['p2', 'p1', 'p-missing']);
  assert.deepEqual(groups[0].items.map(item => item.id), ['b-fallback', 'b-dm']);
  assert.deepEqual(groups[1].items.map(item => item.id), ['a-new', 'a-old']);
  assert.equal(groups[2].projectName, 'p-missing');

  const filtered = archivedGroups(channels, projects, 'p2', 'alpha');
  assert.deepEqual(filtered.map(group => group.projectId), ['p1']);
  assert.deepEqual(filtered[0].items.map(item => item.id), ['a-new', 'a-old']);

  assert.deepEqual(archivedGroups(channels, projects, 'p2', 'nope'), []);
});

test('flattenArchivedGroups emits header rows followed by chat rows', () => {
  const groups = archivedGroups([
    chat('a1', 'p1', {name: 'One', archivedAt: 10}),
    chat('b1', 'p2', {name: 'Two', archivedAt: 20}),
  ], [project('p1', 'Alpha'), project('p2', 'Beta')], 'p1');
  assert.deepEqual(flattenArchivedGroups(groups).map(row => row.key), ['h:p1', 'a1', 'h:p2', 'b1']);
});

test('autoArchiveLabel and autoArchiveCaption match requested copy', () => {
  assert.equal(autoArchiveLabel(24), '24 hours');
  assert.equal(autoArchiveLabel(48), '48 hours');
  assert.equal(autoArchiveLabel(72), '72 hours');
  assert.equal(autoArchiveLabel(0), 'Never');
  assert.equal(autoArchiveLabel(12), '12 hours');
  assert.match(autoArchiveCaption(48), /Recommended\./);
  assert.match(autoArchiveCaption(48), /30 days/);
  assert.match(autoArchiveCaption(0), /strongly recommend archiving/i);
});
