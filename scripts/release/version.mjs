import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

export const repositoryRoot = fileURLToPath(new URL('../../', import.meta.url));
// package.json is the one source of the version; these follow it.
const textVersions = [
  ['crates/umbratic-engine/Cargo.toml', /^version = "([^"]+)"/m, version => version],
  ['Cargo.lock', /name = "umbratic-engine"\r?\nversion = "([^"]+)"/, version => version],
  ['apps/linux/Cargo.toml', /^version = "([^"]+)"/m, version => version],
  ['Cargo.lock', /name = "umbratic-linux"\r?\nversion = "([^"]+)"/, version => version],
  ['macos/Umbratic-macOS/Info.plist', /<key>CFBundleShortVersionString<\/key>\s*<string>([^<]+)<\/string>/, version => version],
  ['macos/Umbratic-macOS/Info.plist', /<key>CFBundleVersion<\/key>\s*<string>([^<]+)<\/string>/, version => version],
  ['ios/Umbratic-iOS/Info.plist', /<key>CFBundleShortVersionString<\/key>\s*<string>([^<]+)<\/string>/, version => version],
  ['ios/Umbratic-iOS/Info.plist', /<key>CFBundleVersion<\/key>\s*<string>([^<]+)<\/string>/, version => version],
  ['apps/windows/Umbratic/UmbraticVersion.h', /^#define UMBRATIC_VERSION "([^"]+)"/m, version => version],
  ['apps/windows/Umbratic.Package/Package.appxmanifest', /<Identity[^>]*\bVersion="([^"]+)"/, version => `${version}.0`],
];

export function validateVersion(version) {
  assert.match(version, /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/, 'Use a stable version such as 1.2.3, without a v prefix or leading zeroes.');
  // Kept for the Windows package, which will share this version: its components are at most 65535.
  assert.ok(version.split('.').every(part => Number(part) <= 65535), 'Version components must be at most 65535.');
  return version;
}

export function checkVersion(root = repositoryRoot) {
  const read = path => readFileSync(resolve(root, path), 'utf8');
  const version = validateVersion(JSON.parse(read('package.json')).version);
  const lock = JSON.parse(read('package-lock.json'));
  assert.equal(lock.version, version, 'npm lockfile version');
  assert.equal(lock.packages[''].version, version, 'npm root package version');
  for (const [path, expression, expected] of textVersions) {
    assert.equal(read(path).match(expression)?.[1], expected(version), `${path} version`);
  }
  return version;
}

export function prepareVersion(version, root = repositoryRoot) {
  validateVersion(version);
  // Read and validate every file before making changes. A malformed source file
  // must not leave half of the app on a different release version.
  const pending = new Map();
  const read = path => readFileSync(resolve(root, path), 'utf8');
  const pkg = JSON.parse(read('package.json'));
  pkg.version = version;
  pending.set('package.json', `${JSON.stringify(pkg, null, 2)}\n`);
  const lock = JSON.parse(read('package-lock.json'));
  assert.ok(lock.packages?.[''], 'npm lockfile is missing its root package.');
  lock.version = version;
  lock.packages[''].version = version;
  pending.set('package-lock.json', `${JSON.stringify(lock, null, 2)}\n`);
  for (const [path, expression, expected] of textVersions) {
    // One file can hold more than one version (Info.plist): apply each change to the pending text.
    const source = pending.get(path) ?? read(path);
    const match = source.match(expression);
    assert.ok(match, `Cannot find the version in ${path}.`);
    pending.set(path, source.replace(expression, value => value.replace(match[1], expected(version))));
  }
  for (const [path, contents] of pending) writeFileSync(resolve(root, path), contents);
  return checkVersion(root);
}
