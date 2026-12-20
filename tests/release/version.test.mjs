import assert from 'node:assert/strict';
import {mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import test from 'node:test';
import {checkVersion, prepareVersion, repositoryRoot, validateVersion} from '../../scripts/release/version.mjs';

const files = [
  'package.json',
  'package-lock.json',
  'Cargo.lock',
  'crates/umbratic-engine/Cargo.toml',
  'apps/linux/Cargo.toml',
  'macos/Umbratic-macOS/Info.plist',
  'ios/Umbratic-iOS/Info.plist',
  'apps/windows/Umbratic/UmbraticVersion.h',
  'apps/windows/Umbratic.Package/Package.appxmanifest',
];
function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'umbratic-versions-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  for (const file of files) {
    mkdirSync(dirname(join(root, file)), {recursive: true});
    writeFileSync(join(root, file), readFileSync(join(repositoryRoot, file)));
  }
  return root;
}
const snapshot = root => files.map(file => readFileSync(join(root, file), 'utf8'));
const plistValue = (root, key) => readFileSync(join(root, 'macos/Umbratic-macOS/Info.plist'), 'utf8')
  .match(new RegExp(`<key>${key}</key>\\s*<string>([^<]+)</string>`))?.[1];

test('the checkout is at one version everywhere', () => {
  assert.equal(checkVersion(), JSON.parse(readFileSync(join(repositoryRoot, 'package.json'), 'utf8')).version);
});

test('version preparation updates every identity and preserves dependency versions', t => {
  const root = fixture(t);
  const originalLock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
  const originalCargo = readFileSync(join(root, 'Cargo.lock'), 'utf8');
  for (const version of ['1.0.1', '1.2.0', '2.0.0']) {
    assert.equal(prepareVersion(version, root), version);
    assert.equal(checkVersion(root), version);
    assert.equal(plistValue(root, 'CFBundleShortVersionString'), version);
    assert.equal(plistValue(root, 'CFBundleVersion'), version);
    assert.match(readFileSync(join(root, 'apps/windows/Umbratic/UmbraticVersion.h'), 'utf8'), new RegExp(`#define UMBRATIC_VERSION "${version}"`));
    assert.match(readFileSync(join(root, 'apps/windows/Umbratic.Package/Package.appxmanifest'), 'utf8'), new RegExp(`Version="${version}\\.0"`));
    const lock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
    for (const [path, pkg] of Object.entries(originalLock.packages)) {
      if (path) assert.deepEqual(lock.packages[path], pkg);
    }
    const withoutEngineVersion = value => value.replace(/(name = "umbratic-(?:engine|linux)"\r?\nversion = ")[^"]+/g, '$1VERSION');
    assert.equal(withoutEngineVersion(readFileSync(join(root, 'Cargo.lock'), 'utf8')), withoutEngineVersion(originalCargo));
  }
});

test('mismatched versions fail validation and can be repaired together', t => {
  const root = fixture(t);
  const plist = join(root, 'macos/Umbratic-macOS/Info.plist');
  writeFileSync(plist, readFileSync(plist, 'utf8').replace(/(<key>CFBundleVersion<\/key>\s*<string>)[^<]+/, '$17'));
  assert.throws(() => checkVersion(root), /Info.plist version/);
  assert.equal(prepareVersion('1.0.0', root), '1.0.0');
  assert.equal(plistValue(root, 'CFBundleVersion'), '1.0.0');
});

test('invalid versions never mutate files', t => {
  const root = fixture(t);
  const before = snapshot(root);
  for (const version of ['v1.2.3', '1.2', '01.2.3', '1.2.3-beta.1', '1.2.3+build', '../2.0.0', '65536.0.0']) {
    assert.throws(() => prepareVersion(version, root));
    assert.deepEqual(snapshot(root), before);
  }
  assert.equal(validateVersion('65535.65535.65535'), '65535.65535.65535');
});

test('a missing version leaves every file unchanged', t => {
  const root = fixture(t);
  const cargo = join(root, 'crates/umbratic-engine/Cargo.toml');
  writeFileSync(cargo, readFileSync(cargo, 'utf8').replace(/^version = "[^"]+"\r?\n/m, ''));
  const before = snapshot(root);
  assert.throws(() => prepareVersion('2.0.0', root), /Cannot find the version/);
  assert.deepEqual(snapshot(root), before);
});
