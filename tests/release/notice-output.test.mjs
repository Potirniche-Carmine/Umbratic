import assert from 'node:assert/strict';
import {mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {renameNoticeOutput} from '../../scripts/notice-output.mjs';

test('publishes a completed notice directory without changing its files', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'umbratic-notices-'));
  t.after(() => rm(root, {recursive: true, force: true}));
  const source = await mkdtemp(path.join(root, 'Notices.tmp-'));
  await writeFile(path.join(source, 'LICENSE'), 'Required dependency notice');
  const destination = path.join(root, 'Notices');
  await renameNoticeOutput(source, destination);
  assert.equal(await readFile(path.join(destination, 'LICENSE'), 'utf8'), 'Required dependency notice');
});

for (const code of ['EPERM', 'EACCES', 'EBUSY']) {
  test(`retries a temporary ${code} without changing the source or destination`, async () => {
    let calls = 0;
    const waits = [];
    await renameNoticeOutput('completed-notices', 'Notices', {
      async rename(source, destination) {
        assert.equal(source, 'completed-notices');
        assert.equal(destination, 'Notices');
        if (++calls <= 2) throw Object.assign(new Error('locked'), {code});
      },
      async delay(ms) { waits.push(ms); },
    });
    assert.equal(calls, 3);
    assert.deepEqual(waits, [100, 200]);
  });
}

test('reports a persistent lock after a bounded wait', async () => {
  const failure = Object.assign(new Error('locked'), {code: 'EPERM'});
  let elapsed = 0;
  let calls = 0;
  await assert.rejects(renameNoticeOutput('source', 'destination', {
    async rename() { calls++; throw failure; },
    async delay(ms) { elapsed += ms; },
  }), error => error === failure);
  assert.equal(calls, 11);
  assert.equal(elapsed, 5500);
});

test('reports other filesystem failures immediately', async () => {
  const failure = Object.assign(new Error('missing source'), {code: 'ENOENT'});
  await assert.rejects(renameNoticeOutput('source', 'destination', {
    async rename() { throw failure; },
    async delay() { assert.fail('Unexpected retry'); },
  }), error => error === failure);
});
