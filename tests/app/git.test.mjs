import assert from 'node:assert/strict';
import test from 'node:test';
import {gitActions, gitActionsReady} from '../../packages/app/src/git.ts';

const idle = {folder: '/Users/you/Projects/app', working: false, pausedUntil: null, waiting: null, landing: null, repliedAt: 1};
const feature = {branch: 'feature/x', base: 'main', dirty: true, ahead: 1, unmerged: 2, remote: true};
const labels = (actions) => actions.map(action => action.label);

test('a branch with changes and work main lacks offers all three, naming its branches', () => {
  const actions = gitActions(feature, idle);
  assert.deepEqual(labels(actions), ['Commit and push', 'Create PR', 'Merge and push']);
  assert.deepEqual(actions.map(action => action.tip), [
    'Commits your changes and pushes feature/x',
    'Opens a pull request from feature/x into main',
    'Merges feature/x into main and pushes main',
  ]);
  assert.deepEqual(actions.map(action => action.message), [
    'Commit any uncommitted changes on `feature/x` and push `feature/x`.',
    'Push `feature/x` if needed, then create a pull request from `feature/x` into `main`.',
    'Merge `feature/x` into `main` and push `main`.',
  ]);
});

test('commit and push shows for uncommitted changes or commits not yet pushed', () => {
  const onMain = {branch: 'main', base: null, dirty: false, ahead: 0, unmerged: 0, remote: true};
  assert.deepEqual(gitActions(onMain, idle), []);
  assert.deepEqual(labels(gitActions({...onMain, dirty: true}, idle)), ['Commit and push']);
  const pushOnly = gitActions({...onMain, ahead: 3}, idle);
  assert.deepEqual(labels(pushOnly), ['Commit and push']);
  assert.equal(pushOnly[0].tip, 'Pushes the commits on main');
});

test('a branch main already has, or one without a base, offers no pull request or merge', () => {
  assert.deepEqual(labels(gitActions({...feature, unmerged: 0}, idle)), ['Commit and push']);
  assert.deepEqual(labels(gitActions({...feature, base: null}, idle)), ['Commit and push']);
  assert.deepEqual(labels(gitActions({...feature, dirty: false, ahead: 0}, idle)), ['Create PR', 'Merge and push']);
});

test('nothing is offered without a remote to push to, or without a repository', () => {
  assert.deepEqual(gitActions({...feature, remote: false}, idle), []);
  assert.deepEqual(gitActions(null, idle), []);
});

test('the buttons wait while the model works, is paused, asks, or a landing card asks', () => {
  assert.equal(gitActionsReady(idle), true);
  assert.equal(gitActionsReady({...idle, folder: null}), false);
  assert.equal(gitActionsReady({...idle, working: true}), false);
  assert.equal(gitActionsReady({...idle, pausedUntil: Date.now() + 60_000}), false);
  assert.equal(gitActionsReady({...idle, waiting: 'question'}), false);
  assert.equal(gitActionsReady({...idle, waiting: 'stopped'}), true);
  for (const status of ['ready', 'conflict', 'pushBlocked']) {
    assert.deepEqual(gitActions(feature, {...idle, landing: {status}}), [], status);
  }
  for (const status of ['appliedLocal', 'appliedPushed', 'keptSeparate', 'branchPushed']) {
    assert.equal(gitActions(feature, {...idle, landing: {status}}).length, 3, status);
  }
});

test('a chat its model has not replied in yet shows no buttons', () => {
  assert.equal(gitActionsReady({...idle, repliedAt: null}), false);
  assert.deepEqual(gitActions(feature, {...idle, repliedAt: null}), []);
});
