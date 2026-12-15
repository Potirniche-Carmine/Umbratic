import assert from 'node:assert/strict';
import test from 'node:test';
import {changesParts, changesSummary, diffLines} from '../../packages/app/src/changes.ts';

const landing = (more = {}) => ({status: 'applied', branch: 'main', commit: 'abc1234def', filesChanged: 4, insertions: 120, deletions: 8,
  files: ['a.ts', 'b.ts', 'c.ts', 'd.ts'], remoteLabel: 'github.com/acme/demo', prUrl: null, error: null, ...more});
const words = parts => parts.map(part => (part.action ? `[${part.label}]` : part.label)).join(' · ');

test('the line under a landed task says what changed, then what can be done with it', () => {
  assert.equal(`${changesSummary(landing())} · ${words(changesParts(landing()))}`, 'Changed 4 files · +120 −8 · [View] · [Undo] · [Push] · [Open PR]');
  assert.equal(changesSummary(landing({filesChanged: 1, insertions: 3, deletions: 0})), 'Changed 1 file · +3');
  assert.deepEqual(changesParts(landing()).map(part => part.action), ['view', 'undo', 'push', 'openPr']);
});

test('pushed, undone and with a pull request, the line reads what was done', () => {
  assert.equal(words(changesParts(landing({status: 'pushed'}))), '[View] · [Undo] · Pushed to github.com/acme/demo · [Open PR]');
  assert.equal(words(changesParts(landing({prUrl: 'https://github.com/acme/demo/pull/7'}))), '[View] · [Undo] · [Push] · [View PR]');
  assert.equal(words(changesParts(landing({status: 'undone'}))), '[View] · Undone');
  assert.equal(words(changesParts(landing({status: 'undone', prUrl: 'https://github.com/acme/demo/pull/7'}))), '[View] · Undone · [View PR]');
});

test('without a remote there is nothing to push, and without a commit nothing to undo', () => {
  assert.equal(words(changesParts(landing({remoteLabel: null}))), '[View] · [Undo]');
  assert.equal(words(changesParts(landing({commit: null, remoteLabel: null, insertions: 0, deletions: 0, filesChanged: 2}))), '[View]');
  assert.equal(changesSummary(landing({commit: null, insertions: 0, deletions: 0, filesChanged: 2})), 'Changed 2 files');
});

test('held up by git, the line offers only Try again', () => {
  const blocked = landing({status: 'blocked', commit: null, error: 'Your folder has unsaved changes in a.ts.'});
  assert.equal(`${changesSummary(blocked)} · ${words(changesParts(blocked))}`, 'Not applied · 4 files · +120 −8 · [Try again]');
});

test('a diff reads as files, hunks and the lines added, taken out and kept, without git’s own header lines', () => {
  const diff = [
    'diff --git a/src/a.ts b/src/a.ts', 'index 1111111..2222222 100644', '--- a/src/a.ts', '+++ b/src/a.ts',
    '@@ -1,3 +1,3 @@', ' keep', '-old', '+new',
    'diff --git a/logo.png b/logo.png', 'new file mode 100644', 'Binary files /dev/null and b/logo.png differ', '',
  ].join('\n');
  assert.deepEqual(diffLines(diff).map(line => [line.kind, line.text]), [
    ['file', 'src/a.ts'], ['hunk', '@@ -1,3 +1,3 @@'], ['context', ' keep'], ['remove', '-old'], ['add', '+new'],
    ['file', 'logo.png'], ['meta', 'Binary file'],
  ]);
  assert.equal(diffLines(diff)[0].path, 'src/a.ts');
});
