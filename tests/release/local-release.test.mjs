import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {basename, dirname, join} from 'node:path';
import test from 'node:test';
import {distributionRepository, localTargets, packageDirectory, parseArgs, release} from '../../scripts/release/local-release.mjs';
import {packageNames, releaseAssetNames} from '../../scripts/release/release.mjs';
import {checkVersion, repositoryRoot} from '../../scripts/release/version.mjs';

const commit = 'c'.repeat(40);
const sha256 = data => createHash('sha256').update(data).digest('hex');
const versionFiles = ['package.json', 'package-lock.json', 'Cargo.lock', 'crates/umbratic-engine/Cargo.toml', 'macos/Umbratic-macOS/Info.plist'];

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'umbratic-local-release-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  for (const file of versionFiles) {
    mkdirSync(dirname(join(root, file)), {recursive: true});
    writeFileSync(join(root, file), readFileSync(join(repositoryRoot, file)));
  }
  const version = checkVersion(root), tag = `v${version}`;
  mkdirSync(join(root, 'docs/releases'), {recursive: true});
  writeFileSync(join(root, `docs/releases/${version}.md`), `Umbratic ${version}\n`);
  const state = {root, version, tag, release: null, dirty: '', commit, branch: 'main', pushed: true, builds: [], packaged: [], verified: [], writes: [], logs: [], signing: [], profile: true, created: null,
    identities: `  1) ${'A'.repeat(40)} "Developer ID Application: Fixture (TEAM123456)"\n     1 valid identities found\n`};
  const write = target => {
    const directory = packageDirectory(root, target);
    mkdirSync(directory, {recursive: true});
    for (const name of packageNames(target)) {
      writeFileSync(join(directory, name), `${name} ${version}`);
      writeFileSync(join(directory, `${name}.sha256`), `${sha256(`${name} ${version}`)}  ${name}\n`);
    }
  };
  const run = (program, args, settings = {}) => {
    if (program === 'git') {
      if (args[0] === 'status') return state.dirty;
      if (args[0] === 'branch' && args[1] === '--show-current') return `${state.branch}\n`;
      if (args[0] === 'branch' && args[1] === '--remotes') { assert.equal(args.at(-1), state.commit); return state.pushed ? '  origin/main\n' : ''; }
      assert.deepEqual(args, ['rev-parse', 'HEAD']);
      return `${state.commit}\n`;
    }
    if (program === 'gh') {
      assert.equal(args.at(-1), distributionRepository); assert.equal(args.at(-2), '--repo'); assert.equal(args[2], tag);
      if (args[1] === 'view') {
        if (!state.release) throw new Error('gh release failed: release not found');
        return JSON.stringify(state.release);
      }
      state.writes.push(args[1]);
      if (args[1] === 'create') {
        assert.ok(args.includes('--draft'));
        state.created = args;
        state.release = {isDraft: true, assets: [], url: 'https://github.com/example/draft', body: readFileSync(args[args.indexOf('--notes-file') + 1], 'utf8')};
      } else if (args[1] === 'upload') {
        assert.equal(state.release.isDraft, true);
        for (const file of args.slice(3, args.indexOf('--clobber'))) {
          const contents = readFileSync(file);
          state.release.assets = [...state.release.assets.filter(asset => asset.name !== basename(file)),
            {name: basename(file), size: contents.length, digest: `sha256:${sha256(contents)}`}];
        }
      } else {
        assert.deepEqual(args.slice(0, 2), ['release', 'edit']); assert.ok(args.includes('--draft=false'));
        state.release.isDraft = false;
      }
      return '';
    }
    if (program === '/usr/bin/security') return state.identities;
    if (program === '/usr/bin/xcrun') { assert.equal(args.at(-1), 'Umbratic'); if (!state.profile) throw new Error('no profile'); return ''; }
    assert.equal(program, 'bash');
    if (args[0] === 'scripts/build-macos.sh') {
      // The build itself always signs ad hoc; packaging signs for distribution.
      assert.ok('UMBRATIC_MACOS_SIGN_IDENTITY' in settings.env && settings.env.UMBRATIC_MACOS_SIGN_IDENTITY === undefined);
      state.builds.push(settings.env); write(`macos-${settings.env.UMBRATIC_BUILD_ARCH}`); return '';
    }
    if (args[0] === 'scripts/package-macos.sh') {
      state.packaged.push(settings.env.UMBRATIC_PACKAGE_ARCH);
      state.signing.push([settings.env.UMBRATIC_MACOS_SIGN_IDENTITY, settings.env.UMBRATIC_NOTARY_PROFILE]); return '';
    }
    assert.equal(args[0], 'scripts/ci/verify-macos-install.sh');
    state.verified.push(basename(args[1]));
    return '';
  };
  state.go = (options = {}, system = 'darwin') => release({version, ...options}, {root, run, platform: system, env: {}, log: line => state.logs.push(line)});
  return state;
}

test('arguments and platform targets', () => {
  assert.deepEqual(parseArgs(['1.2.3', '--publish', '--unsigned', '--arch', 'x64']), {version: '1.2.3', publish: true, unsigned: true, architecture: 'x64'});
  for (const args of [[], ['v1.2.3'], ['1.2.3', '1.2.4'], ['1.2.3', '--arch', 'x86'], ['1.2.3', '--force'], ['1.2.3', '--publish', '--no-upload']])
    assert.throws(() => parseArgs(args));
  assert.deepEqual(localTargets('darwin'), ['macos-arm64', 'macos-x64']);
  assert.deepEqual(localTargets('darwin', 'x64'), ['macos-x64']);
  assert.throws(() => localTargets('win32'), /built on a Mac/);
  assert.throws(() => localTargets('linux'));
});

test('the release is in the source repository, with both Mac CPUs and their checksums', () => {
  assert.equal(distributionRepository, 'Potirniche-Carmine/Umbratic');
  assert.deepEqual(releaseAssetNames, [
    'Umbratic-macos-arm64.tar.gz', 'Umbratic-macos-arm64.tar.gz.sha256', 'Umbratic-macos-arm64.dmg', 'Umbratic-macos-arm64.dmg.sha256',
    'Umbratic-macos-x64.tar.gz', 'Umbratic-macos-x64.tar.gz.sha256', 'Umbratic-macos-x64.dmg', 'Umbratic-macos-x64.dmg.sha256',
  ]);
});

test('builds, checks and uploads both CPUs to a draft; publication is explicit', t => {
  const state = fixture(t);
  const result = state.go();
  assert.equal(result.published, false);
  assert.deepEqual(result.missing, []);
  assert.equal(state.release.isDraft, true);
  assert.match(state.release.body, new RegExp(`<!-- umbratic-source: ${commit} -->`));
  assert.equal(state.created[state.created.indexOf('--target') + 1], commit);
  assert.equal(state.created[state.created.indexOf('--title') + 1], `Umbratic ${state.tag}`);
  assert.deepEqual(state.builds.map(env => env.UMBRATIC_BUILD_ARCH), ['arm64', 'x64']);
  assert.equal(state.builds[0].UMBRATIC_SKIP_TESTS, undefined);
  assert.equal(state.builds[1].UMBRATIC_SKIP_TESTS, '1');
  assert.deepEqual(state.packaged, ['arm64', 'x64']);
  assert.deepEqual(state.verified, ['Umbratic-macos-arm64.dmg', 'Umbratic-macos-x64.dmg']);
  assert.deepEqual(state.signing, Array(2).fill(['A'.repeat(40), 'Umbratic']));
  assert.deepEqual(state.release.assets.map(asset => asset.name).sort(), [...releaseAssetNames].sort());
  assert.deepEqual(state.writes, ['create', 'upload']);
  assert.equal(state.go({skipBuild: true, publish: true}).published, true);
  assert.deepEqual(state.writes, ['create', 'upload', 'upload', 'edit']);
  assert.throws(() => state.go({skipBuild: true}), /already published/);
});

test('publishing refuses a draft that is missing a CPU', t => {
  const state = fixture(t);
  state.go({architecture: 'arm64'});
  assert.throws(() => state.go({skipBuild: true, publish: true, architecture: 'arm64'}), /still needs .*x64/);
  assert.equal(state.release.isDraft, true);
  state.go({architecture: 'x64'});
  assert.equal(state.go({skipBuild: true, publish: true}).published, true);
});

test('stops before building on a wrong version, missing notes, uncommitted changes, another branch or another commit', t => {
  const state = fixture(t);
  assert.throws(() => release({version: '9.9.9'}, {root: state.root, run: () => assert.fail('must not run'), platform: 'darwin'}), /version:prepare -- 9\.9\.9/);
  const notes = join(state.root, `docs/releases/${state.version}.md`);
  writeFileSync(notes, '\n');
  assert.throws(() => state.go(), /release notes/);
  writeFileSync(notes, 'Notes\n');
  state.dirty = '?? stray.txt\n';
  assert.throws(() => state.go(), /Commit your changes/);
  state.dirty = '';
  state.branch = 'feature/x';
  assert.throws(() => state.go(), /from main or release\//);
  state.branch = `release/${state.version}`;
  state.go({architecture: 'arm64'});
  state.commit = 'd'.repeat(40);
  assert.throws(() => state.go(), /started from commit/);
  assert.throws(() => state.go({skipBuild: true, noUpload: true}), /Run again without --skip-build/);
  assert.equal(state.builds.length, 1);
});

test('a commit GitHub does not have yet is not released', t => {
  const state = fixture(t);
  state.pushed = false;
  assert.throws(() => state.go(), /Push main first/);
  assert.equal(state.release, null);
});

test('--no-upload never contacts GitHub', t => {
  const state = fixture(t);
  const result = state.go({noUpload: true, architecture: 'x64'});
  assert.equal(result.uploaded, false);
  assert.deepEqual(result.packages.map(item => item.name), packageNames('macos-x64').flatMap(name => [name, `${name}.sha256`]));
  assert.equal(state.release, null);
  assert.deepEqual(state.writes, []);
});

test('Mac releases are signed unless a development package is requested', t => {
  const state = fixture(t);
  state.profile = false;
  assert.throws(() => state.go({noUpload: true}), /notarytool store-credentials Umbratic/);
  state.profile = true; state.identities = '     0 valid identities found\n';
  assert.throws(() => state.go({noUpload: true}), /No Developer ID Application certificate/);
  assert.equal(state.builds.length, 0);
  state.go({noUpload: true, unsigned: true, architecture: 'arm64'});
  assert.deepEqual(state.signing, [[undefined, undefined]]);
  assert.throws(() => state.go({noUpload: true, skipBuild: true, architecture: 'arm64'}), /No signed macos-arm64 package/);
});
