import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {chmodSync, existsSync, mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import test from 'node:test';
import {repositoryRoot} from '../../scripts/release/version.mjs';

const supported = process.platform !== 'win32';
function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'umbratic-install-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  const applications = join(root, 'Applications with spaces');
  const data = join(root, 'Application Support', 'Umbratic');
  const source = join(root, 'Download', 'Umbratic.app');
  const destination = join(applications, 'Umbratic.app');
  const write = (path, contents, executable = false) => {
    mkdirSync(dirname(path), {recursive: true});
    writeFileSync(path, contents);
    if (executable) chmodSync(path, 0o755);
  };
  write(join(source, 'Contents', 'Info.plist'), 'new version');
  write(join(source, 'Contents', 'MacOS', 'Umbratic'), 'new binary', true);
  write(join(source, 'Contents', 'MacOS', 'umbratic-engine'), 'new engine', true);
  write(join(destination, 'Contents', 'Info.plist'), 'old version');
  write(join(destination, 'removed-in-new-version.txt'), 'old resource');
  write(join(data, 'umbratic.sqlite'), 'existing teams and messages');
  write(join(data, 'window.json'), '{"x":10,"y":10,"width":1028,"height":636}');
  const bin = join(root, 'bin');
  // Mock only the OS commands: the real installer performs every filesystem
  // operation against the fixture, including failed-swap rollback.
  write(join(bin, 'codesign'), '#!/bin/bash\ncase "$*" in *".Umbratic-install."*) [[ "${TEST_VERIFY_FAIL:-0}" != 1 ]] ;; *) exit 0 ;; esac\n', true);
  write(join(bin, 'pgrep'), '#!/bin/bash\n[[ "${TEST_APP_RUNNING:-0}" == 1 ]]\n', true);
  write(join(bin, 'ditto'), '#!/bin/bash\n/bin/cp -R "$1" "$2"\n', true);
  write(join(bin, 'open'), '#!/bin/bash\necho "$*" > "$TEST_OPENED"\n', true);
  write(join(bin, 'mv'), '#!/bin/bash\nif [[ "${TEST_SWAP_FAIL:-0}" == 1 && "$1" == *".Umbratic-install."*"/Umbratic.app" ]]; then exit 1; fi\n/bin/mv "$@"\n', true);
  const install = (env = {}, options = ['--no-launch']) => spawnSync('bash', [join(repositoryRoot, 'scripts/macos/install-app.sh'), source, '--destination', applications, ...options], {
    encoding: 'utf8', env: {...process.env, UMBRATIC_HOME: data, PATH: `${bin}:${process.env.PATH}`, TEST_OPENED: join(root, 'opened'), ...env},
  });
  const assertData = () => {
    assert.equal(readFileSync(join(data, 'umbratic.sqlite'), 'utf8'), 'existing teams and messages');
    assert.equal(readFileSync(join(data, 'window.json'), 'utf8'), '{"x":10,"y":10,"width":1028,"height":636}');
    assert.deepEqual(readdirSync(applications), ['Umbratic.app']);
  };
  return {root, source, destination, applications, install, assertData};
}

test('an upgrade replaces the old bundle, keeps the data, and supports paths with spaces', {skip: !supported}, t => {
  const f = fixture(t);
  const result = f.install();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(readFileSync(join(f.destination, 'Contents', 'Info.plist'), 'utf8'), 'new version');
  assert.equal(existsSync(join(f.destination, 'removed-in-new-version.txt')), false);
  assert.equal(existsSync(join(f.root, 'opened')), false);
  f.assertData();
  // Installing the same version is also safe and launches only when requested.
  assert.equal(f.install({}, []).status, 0);
  assert.equal(readFileSync(join(f.root, 'opened'), 'utf8').trim(), `-a ${f.destination}`);
  f.assertData();
});

test('a first installation needs no previous app', {skip: !supported}, t => {
  const f = fixture(t);
  rmSync(f.destination, {recursive: true});
  const result = f.install();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(readFileSync(join(f.destination, 'Contents', 'Info.plist'), 'utf8'), 'new version');
  f.assertData();
});

for (const [name, env] of [
  ['a failed staged signature', {TEST_VERIFY_FAIL: '1'}],
  ['a failed replacement move', {TEST_SWAP_FAIL: '1'}],
  ['a running application', {TEST_APP_RUNNING: '1'}],
]) {
  test(`${name} leaves the installed app and the data intact`, {skip: !supported}, t => {
    const f = fixture(t);
    assert.notEqual(f.install(env).status, 0);
    assert.equal(readFileSync(join(f.destination, 'Contents', 'Info.plist'), 'utf8'), 'old version');
    assert.equal(existsSync(join(f.destination, 'removed-in-new-version.txt')), true);
    f.assertData();
  });
}

test('an app without its engine is refused', {skip: !supported}, t => {
  const f = fixture(t);
  rmSync(join(f.source, 'Contents', 'MacOS', 'umbratic-engine'));
  const result = f.install();
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /incomplete/);
  f.assertData();
});

test('a relative destination is rejected before installation', {skip: !supported}, t => {
  const f = fixture(t);
  const result = spawnSync('bash', [join(repositoryRoot, 'scripts/macos/install-app.sh'), f.source, '--destination', 'relative/path', '--no-launch'], {encoding: 'utf8'});
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /absolute folder/);
  f.assertData();
});
