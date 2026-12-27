import assert from 'node:assert/strict';
import test from 'node:test';
import {addedFolders, channelFolders, shortPath, splitFolders, withFolder, withoutFolder} from '../../packages/app/src/folders.ts';

test('A channel lists the folder it works in first, then its extra folders', () => {
  assert.deepEqual(channelFolders({folder: '/work/app', extraFolders: ['/work/docs']}), ['/work/app', '/work/docs']);
  assert.deepEqual(channelFolders({folder: null, extraFolders: []}), []);
});

test('A folder is added once', () => {
  assert.deepEqual(withFolder([], '/work/app'), ['/work/app']);
  assert.deepEqual(withFolder(['/work/app'], '/work/docs'), ['/work/app', '/work/docs']);
  const folders = ['/work/app', '/work/docs'];
  assert.equal(withFolder(folders, '/work/docs'), folders);
  assert.equal(withFolder(folders, '/work/app/'), folders);
});

test('Removing the first folder makes the next the one the channel works in', () => {
  const folders = ['/work/app', '/work/docs', '/work/api'];
  assert.deepEqual(splitFolders(withoutFolder(folders, 0)), {folder: '/work/docs', extraFolders: ['/work/api']});
  assert.deepEqual(splitFolders(withoutFolder(folders, 1)), {folder: '/work/app', extraFolders: ['/work/api']});
  assert.deepEqual(splitFolders([]), {folder: null, extraFolders: []});
});

test('A path in the home folder starts with ~', () => {
  assert.equal(shortPath('/Users/ana/Projects/app', '/Users/ana'), '~/Projects/app');
  assert.equal(shortPath('/Users/ana', '/Users/ana/'), '~');
  assert.equal(shortPath('/Users/anabel/app', '/Users/ana'), '/Users/anabel/app');
  assert.equal(shortPath('C:\\Users\\ana\\app', 'C:\\Users\\ana'), '~\\app');
  assert.equal(shortPath('/srv/app'), '/srv/app');
});

test('the message box shows only the folders added to the chat, not its project\'s', () => {
  const project = {folder: '/work/app', extraFolders: ['/work/site/']};
  assert.deepEqual(addedFolders({folder: '/work/app', extraFolders: ['/work/site', '/work/docs']}, project), ['/work/docs']);
  assert.deepEqual(addedFolders({folder: '/work/app', extraFolders: ['/work/site']}, project), []);
  // A chat that works elsewhere still has the project's folder from the project.
  assert.deepEqual(addedFolders({folder: '/work/docs', extraFolders: ['/work/app']}, project), []);
  assert.deepEqual(addedFolders({folder: null, extraFolders: ['/work/docs']}, null), ['/work/docs']);
});
