import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import test from 'node:test';
import {packageFolder, pkgbuild, releaseDigests, srcinfo, writeAurPackage} from '../../scripts/release/aur.mjs';
import {repositoryRoot} from '../../scripts/release/version.mjs';

const digests = {x86_64: 'a'.repeat(64), aarch64: 'b'.repeat(64)};
const asset = (name, digest) => ({name, state: 'uploaded', size: 10, digest: digest && `sha256:${digest}`});
const published = {draft: false, prerelease: false, assets: [
  asset('Umbratic-macos-x64.tar.gz', 'c'.repeat(64)),
  asset('Umbratic-linux-arm64.tar.gz', digests.aarch64),
  asset('Umbratic-linux-x64.tar.gz', digests.x86_64),
]};
const serving = (release, status = 200) => async url => {
  assert.equal(url, 'https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/tags/v1.2.3');
  return {ok: status === 200, status, json: async () => release};
};

test('the committed package is what aur.mjs writes for its version and digests', () => {
  const committed = name => readFileSync(join(repositoryRoot, packageFolder, name), 'utf8');
  const version = /^pkgver=(.+)$/m.exec(committed('PKGBUILD'))[1];
  const sums = Object.fromEntries(['x86_64', 'aarch64'].map(arch => [arch, new RegExp(`^sha256sums_${arch}=\\('([0-9a-f]{64})'\\)$`, 'm').exec(committed('PKGBUILD'))[1]]));
  assert.equal(committed('PKGBUILD'), pkgbuild(version, sums));
  assert.equal(committed('.SRCINFO'), srcinfo(version, sums));
});

test('the PKGBUILD is valid bash that names each CPU\'s archive and digest', {skip: process.platform === 'win32'}, () => {
  const text = pkgbuild('1.2.3', digests);
  const result = spawnSync('bash', ['-c', `set -eu\n${text}\nprintf '%s\\n' "$pkgname" "$pkgver" "\${source_x86_64[0]}" "\${sha256sums_x86_64[0]}" "\${source_aarch64[0]}" "\${sha256sums_aarch64[0]}" "\${depends[*]}"`], {encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.stdout.trim().split('\n'), [
    'umbratic-bin', '1.2.3',
    'umbratic-1.2.3-x86_64.tar.gz::https://github.com/Potirniche-Carmine/Umbratic/releases/download/v1.2.3/Umbratic-linux-x64.tar.gz', digests.x86_64,
    'umbratic-1.2.3-aarch64.tar.gz::https://github.com/Potirniche-Carmine/Umbratic/releases/download/v1.2.3/Umbratic-linux-arm64.tar.gz', digests.aarch64,
    'webkit2gtk-4.1 gtk3 alsa-lib gcc-libs glibc',
  ]);
  assert.match(srcinfo('1.2.3', digests), /\tsource_aarch64 = umbratic-1\.2\.3-aarch64\.tar\.gz::https:\/\/github\.com\/Potirniche-Carmine\/Umbratic\/releases\/download\/v1\.2\.3\/Umbratic-linux-arm64\.tar\.gz\n\tsha256sums_aarch64 = b{64}\n/);
  assert.throws(() => pkgbuild('1.2.3', {x86_64: digests.x86_64}), /aarch64/);
  assert.throws(() => pkgbuild('v1.2.3', digests));
});

test('the digests come from the published release\'s two Linux archives', async () => {
  assert.deepEqual(await releaseDigests('1.2.3', serving(published)), digests);
  await assert.rejects(() => releaseDigests('1.2.3', serving(published, 404)), /no published release v1\.2\.3/);
  await assert.rejects(() => releaseDigests('1.2.3', serving({...published, draft: true})), /not a published release/);
  await assert.rejects(() => releaseDigests('1.2.3', serving({...published, assets: published.assets.slice(0, 2)})), /Umbratic-linux-x64\.tar\.gz/);
  await assert.rejects(() => releaseDigests('1.2.3', serving({...published, assets: [...published.assets.slice(0, 2), asset('Umbratic-linux-x64.tar.gz', null)]})), /Umbratic-linux-x64\.tar\.gz/);
});

test('writing the package rewrites PKGBUILD and .SRCINFO together', async t => {
  const root = mkdtempSync(join(tmpdir(), 'umbratic-aur-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  mkdirSync(join(root, 'packaging/aur'), {recursive: true});
  cpSync(join(repositoryRoot, packageFolder), join(root, packageFolder), {recursive: true});
  await writeAurPackage('1.2.3', {root, fetchFn: serving(published)});
  assert.equal(readFileSync(join(root, packageFolder, 'PKGBUILD'), 'utf8'), pkgbuild('1.2.3', digests));
  assert.equal(readFileSync(join(root, packageFolder, '.SRCINFO'), 'utf8'), srcinfo('1.2.3', digests));
});
