import assert from 'node:assert/strict';
import test from 'node:test';
import {formatDiffSummary, landingView} from '../../packages/app/src/landing.ts';

const base = {
  runId: 'run-1',
  branch: 'umbratic/login-fix',
  baseBranch: 'release/1.2',
  remoteLabel: 'GitHub',
  filesChanged: 3,
  insertions: 42,
  deletions: 8,
  error: null,
};

function allStrings(view) {
  return [view.heading, view.summary, view.error, ...view.options.flatMap(o => [o.label, o.detail])]
    .filter(Boolean)
    .join('\n');
}

test('formatDiffSummary formats counts cleanly without noise on zero additions or deletions', () => {
  assert.equal(formatDiffSummary(1, 4, 1), '1 file \u00b7 +4 \u22121');
  assert.equal(formatDiffSummary(3, 42, 8), '3 files \u00b7 +42 \u22128');
  assert.equal(formatDiffSummary(2, 5, 0), '2 files \u00b7 +5');
  assert.equal(formatDiffSummary(1, 0, 3), '1 file \u00b7 \u22123');
  assert.equal(formatDiffSummary(2, 0, 0), '2 files');
});

test('ready state puts Apply to your folder first as Recommended, Apply and upload second, Keep separate third', () => {
  const withRemote = landingView({...base, status: 'ready'});
  assert.equal(withRemote.heading, 'Where should these changes go?');
  assert.equal(withRemote.summary, '3 files \u00b7 +42 \u22128');
  assert.deepEqual(
    withRemote.options.map(o => [o.action, o.label, !!o.recommended]),
    [
      ['apply', 'Apply to your folder', true],
      ['applyAndPush', 'Apply and upload', false],
      ['keep', 'Keep separate', false],
    ],
  );
  assert.equal(withRemote.options[1].detail, 'Update release/1.2 and upload to GitHub');

  for (const label of ['GitLab', 'Bitbucket', 'online']) {
    const view = landingView({...base, status: 'ready', remoteLabel: label});
    assert.match(view.options[1].detail, new RegExp(label));
    assert.ok(!/origin|worktree/i.test(allStrings(view)));
  }

  const noRemote = landingView({...base, status: 'ready', remoteLabel: null});
  assert.deepEqual(
    noRemote.options.map(o => [o.action, o.label]),
    [
      ['apply', 'Apply to your folder'],
      ['keep', 'Keep separate'],
    ],
  );
});

test('the branch named is the one the folder is on, and a card that asks takes an answer in their own words', () => {
  const ready = landingView({...base, status: 'ready', baseBranch: 'feature/next'});
  assert.equal(ready.options[0].detail, 'Update feature/next in your project folder');
  assert.equal(ready.error, null);
  // Asked again, once the folder was found on another branch than the card named.
  const moved = landingView({...base, status: 'ready', baseBranch: 'feature/next', error: 'Your folder is on feature/next now, not on main.'});
  assert.equal(moved.error, 'Your folder is on feature/next now, not on main.');
  assert.equal(moved.heading, 'Where should these changes go?');

  const asks = status => landingView({...base, status, error: status === 'ready' ? null : 'Could not apply cleanly.'}).other;
  assert.deepEqual(
    ['ready', 'conflict', 'pushBlocked', 'appliedLocal', 'appliedPushed', 'keptSeparate', 'branchPushed'].map(asks),
    [true, true, true, false, false, false, false],
  );
});

test('appliedLocal keeps Applied checked and offers one-click Upload only when a remote exists', () => {
  const withRemote = landingView({...base, status: 'appliedLocal'});
  assert.equal(withRemote.options[0].taken, true);
  assert.equal(withRemote.options[0].label, 'Apply to your folder');
  assert.equal(withRemote.options[1].action, 'push');
  assert.equal(withRemote.options[1].label, 'Upload to GitHub');

  const noRemote = landingView({...base, status: 'appliedLocal', remoteLabel: null});
  assert.equal(noRemote.options.length, 1);
  assert.equal(noRemote.options[0].taken, true);
});

test('appliedPushed, branchPushed, and keptSeparate show clean taken state and follow-ups', () => {
  const appliedPushed = landingView({...base, status: 'appliedPushed'});
  assert.equal(appliedPushed.options.length, 1);
  assert.equal(appliedPushed.options[0].taken, true);
  assert.equal(appliedPushed.options[0].label, 'Applied and uploaded');

  const branchPushed = landingView({...base, status: 'branchPushed'});
  assert.equal(branchPushed.options.length, 1);
  assert.equal(branchPushed.options[0].taken, true);
  assert.equal(branchPushed.options[0].label, 'Uploaded separate branch');

  const kept = landingView({...base, status: 'keptSeparate'});
  assert.deepEqual(
    kept.options.map(o => [o.taken ?? false, o.action ?? null, o.label]),
    [
      [true, null, 'Keep separate'],
      [false, 'apply', 'Apply to your folder'],
      [false, 'pushBranch', 'Upload separate branch'],
    ],
  );
  assert.equal(landingView({...base, status: 'keptSeparate', remoteLabel: null}).options.length, 2);
});

test('conflict differentiates dirty/detached folder errors from branch merge conflicts and omits jargon', () => {
  const dirty = landingView({...base, status: 'conflict', error: 'Your folder has unsaved changes. Save or undo them first, then try Apply again.'});
  assert.deepEqual(
    dirty.options.map(o => [o.action, !!o.recommended]),
    [
      ['apply', true],
      ['keep', false],
    ],
  );

  const divergent = landingView({...base, status: 'conflict', error: 'Could not apply cleanly because release/1.2 also changed: src/app.ts.'});
  assert.deepEqual(
    divergent.options.map(o => [o.action, o.label, !!o.recommended]),
    [
      ['resolveConflicts', 'Have team resolve conflicts', true],
      ['apply', 'Try apply again', false],
      ['keep', 'Keep separate', false],
    ],
  );

  const blocked = landingView({...base, status: 'pushBlocked', error: 'GitHub did not allow uploading directly to release/1.2.'});
  assert.deepEqual(
    blocked.options.map(o => [o.action, o.label, !!o.recommended]),
    [
      ['pushBranch', 'Upload on separate branch', true],
      ['push', 'Try upload again', false],
      ['keep', 'Keep local', false],
    ],
  );

  for (const view of [dirty, divergent, blocked]) {
    assert.ok(!/origin|worktree/i.test(allStrings(view)), allStrings(view));
  }
});
