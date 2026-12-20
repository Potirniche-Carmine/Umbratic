import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {basename, dirname, join} from 'node:path';
import test from 'node:test';
import {distributionRepository, localTargets, packageDirectory, parseArgs, release} from '../../scripts/release/local-release.mjs';
import {packageNames, releaseAssetNames, targets} from '../../scripts/release/release.mjs';
import {checkVersion, repositoryRoot} from '../../scripts/release/version.mjs';

const commit = 'c'.repeat(40);
const sha256 = data => createHash('sha256').update(data).digest('hex');
const versionFiles = [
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
  const root = mkdtempSync(join(tmpdir(), 'umbratic-local-release-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  for (const file of versionFiles) {
    mkdirSync(dirname(join(root, file)), {recursive: true});
    writeFileSync(join(root, file), readFileSync(join(repositoryRoot, file)));
  }
  const version = checkVersion(root), tag = `v${version}`;
  mkdirSync(join(root, 'docs/releases'), {recursive: true});
  writeFileSync(join(root, `docs/releases/${version}.md`), `Umbratic ${version}\n`);
  const state = {
    root, version, tag, release: null, dirty: '', commit, branch: 'main', pushed: true, tagCommit: null, tagOnMain: true,
    machine: 'x64', builds: [], packaged: [], verified: [], writes: [], logs: [], signing: [], profiles: new Set(['Umbratic']), windowsSignOk: true, created: null,
    identities: `  1) ${'A'.repeat(40)} "Developer ID Application: Fixture (TEAM123456)"\n     1 valid identities found\n`,
  };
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
      if (args[0] === 'branch' && args[1] === '--remotes') {
        assert.equal(args[3], state.commit);
        if (args.includes('--list')) { assert.deepEqual(args.slice(5), ['origin/main', `origin/release/${version}`]); return state.tagOnMain ? '  origin/main\n' : ''; }
        return state.pushed ? '  origin/main\n' : '';
      }
      if (args[0] === 'rev-parse' && args[1] === '--verify') {
        assert.deepEqual(args, ['rev-parse', '--verify', '--quiet', `refs/tags/${tag}^{commit}`]);
        if (!state.tagCommit) throw new Error('git rev-parse failed.');
        return `${state.tagCommit}\n`;
      }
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
    if (program === '/usr/bin/xcrun') { if (!state.profiles.has(args.at(-1))) throw new Error('no profile'); return ''; }
    if (program === 'powershell.exe') {
      const script = args[args.indexOf('-File') + 1];
      if (script === 'scripts/windows/sign.ps1') {
        assert.ok(args.includes('-Check'));
        if (!state.windowsSignOk) throw new Error('powershell.exe -NoProfile failed: Sign in to Azure with: az login');
        return '';
      }
      const arch = args[args.indexOf('-Architecture') + 1];
      if (script === 'scripts/windows/build.ps1') {
        state.builds.push({platform: 'windows', arch, skipTests: args.includes('-SkipTests')});
        return '';
      }
      if (script === 'scripts/windows/package.ps1') {
        state.packaged.push(`windows-${arch}`);
        state.signing.push(['windows', args.includes('-Sign')]);
        write(`windows-${arch}`);
        return '';
      }
      assert.equal(script, 'scripts/windows/setup.ps1');
      state.verified.push(`Umbratic-windows-${arch}-setup.exe`);
      return '';
    }
    assert.equal(program, 'bash');
    if (args[0] === 'scripts/build-linux.sh') {
      // The Linux build writes only the archive; the release adds the checksum beside it.
      assert.equal(settings.env.UMBRATIC_RELEASE, '1');
      const name = `Umbratic-linux-${state.machine}.tar.gz`;
      mkdirSync(packageDirectory(root, `linux-${state.machine}`), {recursive: true});
      writeFileSync(join(packageDirectory(root, `linux-${state.machine}`), name), `${name} ${version}`);
      state.builds.push({platform: 'linux', arch: state.machine}); state.packaged.push(`linux-${state.machine}`);
      return '';
    }
    if (args[0] === 'scripts/build-macos.sh') {
      // The build itself always signs ad hoc; packaging signs for distribution.
      assert.ok('UMBRATIC_MACOS_SIGN_IDENTITY' in settings.env && settings.env.UMBRATIC_MACOS_SIGN_IDENTITY === undefined);
      state.builds.push(settings.env); write(`macos-${settings.env.UMBRATIC_BUILD_ARCH}`); return '';
    }
    if (args[0] === 'scripts/package-macos.sh') {
      state.packaged.push(`macos-${settings.env.UMBRATIC_PACKAGE_ARCH}`);
      state.signing.push([settings.env.UMBRATIC_MACOS_SIGN_IDENTITY, settings.env.UMBRATIC_NOTARY_PROFILE]); return '';
    }
    assert.equal(args[0], 'scripts/ci/verify-macos-install.sh');
    state.verified.push(basename(args[1]));
    return '';
  };
  state.write = write;
  state.go = (options = {}, system = 'darwin', extra = {}) => release({version, ...options}, {root, run, platform: system, machine: state.machine, env: {}, log: line => state.logs.push(line), ...extra});
  state.run = run;
  return state;
}

test('arguments and platform targets', () => {
  assert.deepEqual(parseArgs(['1.2.3', '--publish', '--unsigned', '--arch', 'x64']), {version: '1.2.3', publish: true, unsigned: true, architecture: 'x64'});
  assert.deepEqual(parseArgs(['1.2.3', '--rebuild']), {version: '1.2.3', rebuild: true});
  assert.deepEqual(parseArgs(['1.2.3', '--prebuilt', '--publish']), {version: '1.2.3', prebuilt: true, publish: true});
  for (const args of [[], ['v1.2.3'], ['1.2.3', '1.2.4'], ['1.2.3', '--arch', 'x86'], ['1.2.3', '--force'], ['1.2.3', '--publish', '--no-upload'], ['1.2.3', '--skip-build', '--rebuild'],
    ['1.2.3', '--prebuilt', '--arch', 'x64'], ['1.2.3', '--prebuilt', '--skip-build'], ['1.2.3', '--prebuilt', '--rebuild'], ['1.2.3', '--prebuilt', '--unsigned']])
    assert.throws(() => parseArgs(args));
  assert.deepEqual(localTargets('darwin'), ['macos-arm64', 'macos-x64']);
  assert.deepEqual(localTargets('darwin', 'x64'), ['macos-x64']);
  assert.deepEqual(localTargets('win32'), ['windows-arm64', 'windows-x64']);
  assert.deepEqual(localTargets('win32', 'arm64'), ['windows-arm64']);
  assert.deepEqual(localTargets('linux', undefined, 'x64'), ['linux-x64']);
  assert.deepEqual(localTargets('linux', 'arm64', 'arm64'), ['linux-arm64']);
  assert.throws(() => localTargets('linux', 'arm64', 'x64'), /builds x64 packages only/);
  assert.throws(() => localTargets('linux', undefined, 'ia32'), /arm64 or x64/);
  assert.throws(() => localTargets('freebsd'), /macOS, Windows or Linux/);
});

test('the release holds the macOS, Windows and Linux builds without .sha256 sidecars', () => {
  assert.equal(distributionRepository, 'Potirniche-Carmine/Umbratic');
  assert.deepEqual(releaseAssetNames, [
    'Umbratic-macos-arm64.tar.gz', 'Umbratic-macos-arm64.dmg',
    'Umbratic-macos-x64.tar.gz', 'Umbratic-macos-x64.dmg',
    'Umbratic-windows-arm64.zip', 'Umbratic-windows-arm64-setup.exe',
    'Umbratic-windows-x64.zip', 'Umbratic-windows-x64-setup.exe',
    'Umbratic-linux-arm64.tar.gz', 'Umbratic-linux-x64.tar.gz',
  ]);
});

test('Mac, Windows and Linux upload to the same draft; publishing waits until all 10 files exist', async t => {
  const state = fixture(t);
  const macResult = await state.go({}, 'darwin');
  assert.equal(macResult.published, false);
  assert.equal(macResult.missing.length, 6);
  assert.ok(macResult.missing.every(name => name.includes('windows-') || name.includes('linux-')));
  assert.equal(state.release.isDraft, true);
  assert.match(state.release.body, new RegExp(`<!-- umbratic-source: ${commit} -->`));
  assert.equal(state.created[state.created.indexOf('--target') + 1], commit);
  assert.equal(state.created[state.created.indexOf('--title') + 1], `Umbratic ${state.tag}`);
  await assert.rejects(() => state.go({skipBuild: true, publish: true}, 'darwin'), /still needs .*windows-arm64/);
  assert.equal(state.release.isDraft, true);

  const winResult = await state.go({}, 'win32');
  assert.equal(winResult.published, false);
  assert.deepEqual(winResult.missing, ['Umbratic-linux-arm64.tar.gz', 'Umbratic-linux-x64.tar.gz']);
  const linuxResult = await state.go({}, 'linux');
  assert.deepEqual(linuxResult.missing, ['Umbratic-linux-arm64.tar.gz']);
  await assert.rejects(() => state.go({skipBuild: true, publish: true}, 'linux'), /still needs Umbratic-linux-arm64\.tar\.gz/);
  state.machine = 'arm64';
  const armResult = await state.go({}, 'linux');
  assert.deepEqual(armResult.missing, []);
  assert.deepEqual(state.release.assets.map(asset => asset.name).sort(), [...releaseAssetNames].sort());
  assert.deepEqual(state.packaged, ['macos-arm64', 'macos-x64', 'windows-arm64', 'windows-x64', 'linux-x64', 'linux-arm64']);
  assert.deepEqual(state.verified, ['Umbratic-macos-arm64.dmg', 'Umbratic-macos-x64.dmg', 'Umbratic-windows-arm64-setup.exe', 'Umbratic-windows-x64-setup.exe']);
  assert.deepEqual(state.signing, [
    ['A'.repeat(40), 'Umbratic'], ['A'.repeat(40), 'Umbratic'],
    ['windows', true], ['windows', true],
  ]);

  assert.equal((await state.go({skipBuild: true, publish: true}, 'linux')).published, true);
  await assert.rejects(() => state.go({skipBuild: true}, 'darwin'), /already published/);
  // Temporary release staging is cleaned up and never leaves release folders inside build/.
  assert.equal(existsSync(join(state.root, 'build')), false);
  assert.deepEqual(readdirSync(join(state.root, '.build')).filter(name => name.startsWith('release-') && name !== 'release-stamps'), []);
});

test('stops before building on a wrong version, missing notes, uncommitted changes, another branch or another commit', async t => {
  const state = fixture(t);
  await assert.rejects(() => release({version: '9.9.9'}, {root: state.root, run: () => assert.fail('must not run'), platform: 'darwin'}), /version:prepare -- 9\.9\.9/);
  const notes = join(state.root, `docs/releases/${state.version}.md`);
  writeFileSync(notes, '\n');
  await assert.rejects(() => state.go(), /release notes/);
  writeFileSync(notes, 'Notes\n');
  state.dirty = '?? stray.txt\n';
  await assert.rejects(() => state.go(), /Commit your changes/);
  state.dirty = '';
  state.branch = 'feature/x';
  await assert.rejects(() => state.go(), /from main or release\//);
  state.branch = `release/${state.version}`;
  await state.go({architecture: 'arm64'});
  state.commit = 'd'.repeat(40);
  await assert.rejects(() => state.go({}, 'win32'), /started from commit/);
  await assert.rejects(() => state.go({skipBuild: true, noUpload: true}), /Run again without --skip-build/);
  assert.equal(state.builds.length, 1);
});

test('a commit GitHub does not have yet is not released', async t => {
  const state = fixture(t);
  state.pushed = false;
  await assert.rejects(() => state.go(), /Push main first/);
  assert.equal(state.release, null);
});

test('a detached checkout is released only at the version tag, on main or release/VERSION', async t => {
  const state = fixture(t);
  state.branch = '';
  const refused = /or from the v\d+\.\d+\.\d+ tag on one of them, not a detached checkout/;
  await assert.rejects(() => state.go({noUpload: true}), refused);
  state.tagCommit = 'e'.repeat(40);
  await assert.rejects(() => state.go({noUpload: true}), refused);
  state.tagCommit = commit; state.tagOnMain = false;
  await assert.rejects(() => state.go({noUpload: true}), refused);
  assert.equal(state.builds.length, 0);
  state.tagOnMain = true;
  await state.go({noUpload: true, architecture: 'arm64'});
  assert.equal(state.builds.length, 1);
});

test('--prebuilt uploads all 10 files built by the release workflow to one draft, building nothing', async t => {
  const state = fixture(t);
  state.branch = ''; state.tagCommit = commit;
  for (const target of targets) state.write(target);
  const dmg = join(packageDirectory(state.root, 'macos-x64'), 'Umbratic-macos-x64.dmg');
  rmSync(dmg);
  await assert.rejects(() => state.go({prebuilt: true}, 'linux'), /Missing package: .*Umbratic-macos-x64\.dmg/);
  assert.deepEqual(state.writes, []);
  state.write('macos-x64');
  const result = await state.go({prebuilt: true}, 'linux');
  assert.equal(result.published, false);
  assert.deepEqual(result.missing, []);
  assert.deepEqual(state.release.assets.map(asset => asset.name).sort(), [...releaseAssetNames].sort());
  assert.match(state.release.body, new RegExp(`<!-- umbratic-source: ${commit} -->`));
  assert.ok(state.created.includes('--verify-tag') && !state.created.includes('--target'), 'the draft uses the pushed tag');
  assert.deepEqual([state.builds, state.packaged, state.signing], [[], [], []]);
  assert.equal((await state.go({prebuilt: true, publish: true}, 'linux')).published, true);
});

test('--no-upload never contacts GitHub on macOS, Windows or Linux', async t => {
  const state = fixture(t);
  const mac = await state.go({noUpload: true, architecture: 'x64'}, 'darwin');
  assert.equal(mac.uploaded, false);
  assert.deepEqual(mac.packages.map(item => item.name), packageNames('macos-x64'));
  const win = await state.go({noUpload: true, architecture: 'arm64', unsigned: true}, 'win32');
  assert.equal(win.uploaded, false);
  assert.deepEqual(win.packages.map(item => item.name), packageNames('windows-arm64'));
  const linux = await state.go({noUpload: true}, 'linux');
  assert.deepEqual(linux.packages.map(item => item.name), ['Umbratic-linux-x64.tar.gz']);
  assert.equal(readFileSync(`${linux.packages[0].file}.sha256`, 'utf8'), `${linux.packages[0].sha256}  Umbratic-linux-x64.tar.gz\n`);
  assert.equal(state.release, null);
  assert.deepEqual(state.writes, []);
});

test('Mac and Windows releases are signed unless a development package is requested', async t => {
  const state = fixture(t);
  state.profiles = new Set();
  await assert.rejects(() => state.go({noUpload: true}, 'darwin'), /notarytool store-credentials Umbratic/);
  // Falls back cleanly to an existing Relua notarytool profile when Umbratic is not stored separately.
  state.profiles = new Set(['Relua']);
  await state.go({noUpload: true, architecture: 'arm64'}, 'darwin');
  assert.deepEqual(state.signing, [['A'.repeat(40), 'Relua']]);
  state.signing = []; state.builds = [];
  state.profiles = new Set(['Umbratic']); state.identities = '     0 valid identities found\n';
  await assert.rejects(() => state.go({noUpload: true}, 'darwin'), /No Developer ID Application certificate/);
  state.windowsSignOk = false;
  await assert.rejects(() => state.go({noUpload: true}, 'win32'), /az login/);
  assert.equal(state.builds.length, 0);
  await state.go({noUpload: true, unsigned: true, architecture: 'arm64'}, 'darwin');
  await state.go({noUpload: true, unsigned: true, architecture: 'arm64'}, 'win32');
  assert.deepEqual(state.signing, [[undefined, undefined], ['windows', false]]);
  await assert.rejects(() => state.go({noUpload: true, skipBuild: true, architecture: 'arm64'}, 'darwin'), /No signed macos-arm64 package/);
  await assert.rejects(() => state.go({noUpload: true, skipBuild: true, architecture: 'arm64'}, 'win32'), /No signed windows-arm64 package/);
});

test('macOS packaging overlaps across architectures while builds stay sequential', async t => {
  const state = fixture(t);
  const events = [];
  let activePackages = 0, maxActivePackages = 0, activeBuilds = 0, maxActiveBuilds = 0;
  let releaseArm64Package;
  const arm64PackageGate = new Promise(resolve => { releaseArm64Package = resolve; });
  const runAsync = async (program, args, settings) => {
    if (program === 'bash' && args[0] === 'scripts/build-macos.sh') {
      const arch = settings.env.UMBRATIC_BUILD_ARCH;
      activeBuilds++; maxActiveBuilds = Math.max(maxActiveBuilds, activeBuilds);
      events.push(`build-start:${arch}`);
      await new Promise(resolve => setImmediate(resolve));
      const output = state.run(program, args, settings);
      events.push(`build-end:${arch}`);
      activeBuilds--;
      return output;
    }
    if (program === 'bash' && args[0] === 'scripts/package-macos.sh') {
      const arch = settings.env.UMBRATIC_PACKAGE_ARCH;
      activePackages++; maxActivePackages = Math.max(maxActivePackages, activePackages);
      events.push(`package-start:${arch}`);
      if (arch === 'arm64') await arm64PackageGate;
      else releaseArm64Package();
      const output = state.run(program, args, settings);
      events.push(`package-end:${arch}`);
      activePackages--;
      return output;
    }
    return state.run(program, args, settings);
  };
  await state.go({noUpload: true}, 'darwin', {runAsync});
  assert.equal(maxActiveBuilds, 1);
  assert.equal(maxActivePackages, 2);
  assert.ok(events.indexOf('package-start:arm64') < events.indexOf('build-start:x64'));
  assert.ok(events.indexOf('package-start:x64') < events.indexOf('package-end:arm64'));
});

test('retries reuse already-built targets for the same commit unless --rebuild is passed or files are missing', async t => {
  const state = fixture(t);
  let failX64Package = true;
  const runAsync = async (program, args, settings) => {
    if (program === 'bash' && args[0] === 'scripts/package-macos.sh' && settings.env.UMBRATIC_PACKAGE_ARCH === 'x64' && failX64Package) {
      throw new Error('x64 notarization failed');
    }
    return state.run(program, args, settings);
  };
  await assert.rejects(() => state.go({noUpload: true}, 'darwin', {runAsync}), /x64 notarization failed/);
  assert.deepEqual(state.packaged, ['macos-arm64']);
  // On retry, arm64 is reused automatically and only x64 is built and packaged.
  failX64Package = false;
  state.builds = []; state.packaged = []; state.logs = [];
  await state.go({noUpload: true}, 'darwin', {runAsync});
  assert.deepEqual(state.packaged, ['macos-x64']);
  assert.ok(state.logs.some(line => line.includes('Reusing macos-arm64 package from this commit.')));
  // Removing a packaged file invalidates reuse for that target only.
  rmSync(join(packageDirectory(state.root, 'macos-arm64'), 'Umbratic-macos-arm64.dmg'));
  state.builds = []; state.packaged = [];
  await state.go({noUpload: true}, 'darwin', {runAsync});
  assert.deepEqual(state.packaged, ['macos-arm64']);
  // --rebuild forces both architectures to rebuild even when stamps match.
  state.builds = []; state.packaged = [];
  await state.go({noUpload: true, rebuild: true}, 'darwin', {runAsync});
  assert.deepEqual(state.packaged, ['macos-arm64', 'macos-x64']);
});
