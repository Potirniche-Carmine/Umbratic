import assert from 'node:assert/strict';
import {cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import test from 'node:test';
import {
  checkAppBoundaries,
  checkArchitecture,
  checkContractParity,
  checkEngineAndHostInvariants,
  checkMarkdownHygiene,
  checkReleaseDocs,
  checkSettingsSync,
  repositoryRoot,
} from '../../scripts/ci/check-architecture.mjs';

function copySubset(files) {
  const dir = mkdtempSync(join(tmpdir(), 'umbratic-arch-'));
  for (const rel of files) {
    const dest = join(dir, rel);
    mkdirSync(dirname(dest), {recursive: true});
    cpSync(join(repositoryRoot, rel), dest, {recursive: true});
  }
  return dir;
}

test('the repository passes every executable architecture invariant', () => {
  assert.deepEqual(checkArchitecture(repositoryRoot), []);
});

test('contract parity catches drift between model.rs, protocol.ts, and engine.rs', () => {
  const dir = copySubset([
    'crates/umbratic-engine/src/model.rs',
    'crates/umbratic-engine/src/engine.rs',
    'crates/umbratic-engine/src/server.rs',
    'packages/app/src/protocol.ts',
  ]);
  try {
    assert.deepEqual(checkContractParity(dir), []);

    // Add an unmatched field in model.rs -> caught immediately.
    const modelPath = join(dir, 'crates/umbratic-engine/src/model.rs');
    // A Windows checkout has CRLF line ends: the field is found either way.
    writeFileSync(modelPath, readFileSync(modelPath, 'utf8').replace(/\r\n/g, '\n').replace('pub folder: bool,\n}', 'pub folder: bool,\n    pub ghost_field: bool,\n}'));
    const fieldErrors = checkContractParity(dir);
    assert.ok(fieldErrors.some(msg => msg.includes('ghost_field')), fieldErrors.join('\n'));

    // Add an unmatched RPC method in protocol.ts -> caught immediately.
    const protoPath = join(dir, 'packages/app/src/protocol.ts');
    writeFileSync(protoPath, readFileSync(protoPath, 'utf8').replace("'stop':", "'phantom.op': {params: {}; result: null};\n  'stop':"));
    const methodErrors = checkContractParity(dir);
    assert.ok(methodErrors.some(msg => msg.includes('phantom.op')), methodErrors.join('\n'));
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('settings sync catches omitted Settings fields in useEngine.ts sameSettings', () => {
  const dir = copySubset(['packages/app/src/protocol.ts', 'packages/app/src/useEngine.ts']);
  try {
    assert.deepEqual(checkSettingsSync(dir), []);
    const useEnginePath = join(dir, 'packages/app/src/useEngine.ts');
    writeFileSync(useEnginePath, readFileSync(useEnginePath, 'utf8').replace(' || a.keepAwake !== b.keepAwake', ''));
    const errors = checkSettingsSync(dir);
    assert.ok(errors.some(msg => msg.includes('Settings.keepAwake')), errors.join('\n'));
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('app boundaries catch hardcoded colors, client storage, web imports, and unwired shortcuts', () => {
  const dir = copySubset(['packages/app/src']);
  try {
    assert.deepEqual(checkAppBoundaries(dir), []);

    writeFileSync(
      join(dir, 'packages/app/src/BadProbe.tsx'),
      "import {View} from 'react-native-web';\n" +
      "export const bad = () => { localStorage.setItem('x', '1'); document.title = 'x'; return '#ff00ff'; };\n",
    );
    const errors = checkAppBoundaries(dir);
    assert.ok(errors.some(msg => msg.includes('react-native-web')), errors.join('\n'));
    assert.ok(errors.some(msg => msg.includes('localStorage')), errors.join('\n'));
    assert.ok(errors.some(msg => msg.includes('document.title')), errors.join('\n'));
    assert.ok(errors.some(msg => msg.includes('#ff00ff')), errors.join('\n'));
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('engine and host invariants catch non-loopback bind, HTTP crates, CLI leakage, stray folder removal, and wrong release repo', () => {
  const dir = copySubset([
    'crates/umbratic-engine/Cargo.toml',
    'crates/umbratic-engine/src',
    'macos/Umbratic-macOS/AppDelegate.mm',
    'apps/windows/Umbratic/Main.cpp',
    'apps/windows/Umbratic/UmbraticModule.cpp',
    'packages/app/src/updates.ts',
    'packages/app/src/SettingsPage.tsx',
    'native/macos/UMUpdater.mm',
    'native/shared/UpdateRelease.h',
    'apps/windows/Umbratic/Updater/update-core.psm1',
    'apps/windows/Umbratic/Updater/update-helper.ps1',
    'scripts/release/local-release.mjs',
    'scripts/release/aur.mjs',
    'scripts/install-linux.sh',
    'packaging/aur/umbratic-bin/PKGBUILD',
    'scripts/windows/setup.iss',
  ]);
  try {
    assert.deepEqual(checkEngineAndHostInvariants(dir), []);

    const mainPath = join(dir, 'crates/umbratic-engine/src/main.rs');
    writeFileSync(mainPath, readFileSync(mainPath, 'utf8').replace('"127.0.0.1"', '"0.0.0.0"'));
    const cargoPath = join(dir, 'crates/umbratic-engine/Cargo.toml');
    writeFileSync(cargoPath, readFileSync(cargoPath, 'utf8') + '\nreqwest = "0.12"\n');
    const updatesPath = join(dir, 'packages/app/src/updates.ts');
    writeFileSync(updatesPath, readFileSync(updatesPath, 'utf8').replace('Potirniche-Carmine/Umbratic', 'Potirniche-Carmine/umbratic-releases'));
    const installPath = join(dir, 'scripts/install-linux.sh');
    writeFileSync(installPath, readFileSync(installPath, 'utf8').replaceAll('Potirniche-Carmine/Umbratic', 'someone-else/Umbratic'));

    const worktreesPath = join(dir, 'crates/umbratic-engine/src/worktrees.rs');
    writeFileSync(
      worktreesPath,
      'fn probe(dir: &std::path::Path) { let _ = std::fs::remove_dir_all(dir); let _ = ["worktree", "prune"]; }\n' + readFileSync(worktreesPath, 'utf8'),
    );

    const errors = checkEngineAndHostInvariants(dir);
    assert.ok(errors.some(msg => msg.includes('remove_own_folder')), errors.join('\n'));
    assert.ok(errors.some(msg => msg.includes('worktree prune')), errors.join('\n'));
    assert.ok(errors.some(msg => msg.includes('127.0.0.1')), errors.join('\n'));
    assert.ok(errors.some(msg => msg.includes('reqwest')), errors.join('\n'));
    assert.ok(errors.some(msg => msg.includes('Potirniche-Carmine/umbratic-releases')), errors.join('\n'));
    assert.ok(errors.some(msg => msg === 'scripts/install-linux.sh must reference Potirniche-Carmine/Umbratic.'), errors.join('\n'));
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('release doc check enforces CHANGELOG and docs/releases/<version>.md heading and bullet lockstep', () => {
  const dir = copySubset(['package.json', 'CHANGELOG.md', 'docs/releases']);
  try {
    assert.deepEqual(checkReleaseDocs(dir), []);
    // Under the first heading, which is this version's: a bullet at the end would be an earlier version's.
    writeFileSync(join(dir, 'CHANGELOG.md'), readFileSync(join(dir, 'CHANGELOG.md'), 'utf8').replace(/^(## \[.*)$/m, '$1\n\n- Extra unmatched bullet.'));
    const driftErrors = checkReleaseDocs(dir);
    assert.ok(driftErrors.some(msg => msg.includes('out of lockstep')), driftErrors.join('\n'));

    writeFileSync(join(dir, 'CHANGELOG.md'), '# Changelog\n');
    const missingErrors = checkReleaseDocs(dir);
    assert.ok(missingErrors.some(msg => msg.includes('CHANGELOG.md')), missingErrors.join('\n'));
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('markdown hygiene rejects stray planning, analysis, or extra doc files', () => {
  const dir = copySubset(['README.md', 'AGENTS.md', 'CHANGELOG.md', 'docs/releases']);
  try {
    assert.deepEqual(checkMarkdownHygiene(dir), []);
    writeFileSync(join(dir, 'PLAN.md'), '# Temporary plan\n');
    const errors = checkMarkdownHygiene(dir);
    assert.ok(errors.some(msg => msg.includes('PLAN.md')), errors.join('\n'));
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});
