import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {chmodSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import test from 'node:test';
import {repositoryRoot} from '../../scripts/release/version.mjs';

const script = join(repositoryRoot, 'scripts/install-linux.sh');
const supported = process.platform !== 'win32';

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'umbratic-install-linux-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  const write = (path, contents, executable = false) => {
    mkdirSync(dirname(path), {recursive: true});
    writeFileSync(path, contents);
    if (executable) chmodSync(path, 0o755);
  };
  const prefix = join(root, 'home with spaces', '.local');
  const app = join(prefix, 'lib', 'umbratic');
  const data = join(prefix, 'share', 'umbratic');
  write(join(data, 'umbratic.sqlite'), 'existing teams and messages');
  // An archive laid out as scripts/build-linux.sh makes it: one umbratic/ folder.
  const archive = (version, extra = {}) => {
    const source = join(root, `source-${version}`);
    rmSync(source, {recursive: true, force: true});
    write(join(source, 'umbratic', 'umbratic'), `host ${version}`, true);
    write(join(source, 'umbratic', 'umbratic-engine'), `engine ${version}`, true);
    write(join(source, 'umbratic', 'web', 'index.html'), version);
    write(join(source, 'umbratic', 'umbratic.desktop'), '[Desktop Entry]\nName=Umbratic\nExec=umbratic %U\nIcon=umbratic\nType=Application\n');
    write(join(source, 'umbratic', 'umbratic.png'), `icon ${version}`);
    write(join(source, 'umbratic', 'LICENSE'), 'MIT License');
    for (const [name, contents] of Object.entries(extra)) write(join(source, 'umbratic', name), contents);
    const file = join(root, `Umbratic-linux-x64-${version}.tar.gz`);
    assert.equal(spawnSync('tar', ['-czf', file, '-C', source, 'umbratic']).status, 0);
    return {file, sha256: createHash('sha256').update(readFileSync(file)).digest('hex')};
  };
  // Mock only the OS commands that differ from a Linux PC; the real script does every file operation.
  const bin = join(root, 'bin');
  write(join(bin, 'uname'), '#!/bin/bash\ncase "$1" in -s) echo Linux ;; -m) echo "${TEST_MACHINE:-x86_64}" ;; *) /usr/bin/uname "$@" ;; esac\n', true);
  write(join(bin, 'ldd'), '#!/bin/bash\n[[ "${TEST_NO_WEBKIT:-0}" == 1 ]] && echo "\tlibwebkit2gtk-4.1.so.0 => not found"\nexit 0\n', true);
  if (spawnSync('sh', ['-c', 'command -v sha256sum']).status !== 0) write(join(bin, 'sha256sum'), '#!/bin/bash\nexec shasum -a 256 "$@"\n', true);
  if (spawnSync('sh', ['-c', 'command -v setsid']).status !== 0) write(join(bin, 'setsid'), '#!/bin/bash\nexec "$@"\n', true);
  const run = (args = [], env = {}) => spawnSync('bash', [script, ...args], {
    encoding: 'utf8', env: {...process.env, PATH: `${bin}:${process.env.PATH}`, UMBRATIC_INSTALL_PREFIX: prefix, ...env},
  });
  const install = (built, env = {}) => run([], {UMBRATIC_INSTALL_URL: `file://${built.file}`, UMBRATIC_INSTALL_SHA256: built.sha256, ...env});
  const assertData = () => assert.equal(readFileSync(join(data, 'umbratic.sqlite'), 'utf8'), 'existing teams and messages');
  return {root, prefix, app, bin, write, archive, run, install, assertData};
}

test('installs the archive, links the command, and adds the menu entry and icon', {skip: !supported}, t => {
  const f = fixture(t);
  const result = f.install(f.archive('1.0.0'), {TEST_NO_WEBKIT: '1'});
  assert.equal(result.status, 0, result.stderr);
  assert.equal(readFileSync(join(f.app, 'umbratic'), 'utf8'), 'host 1.0.0');
  assert.equal(readlinkSync(join(f.prefix, 'bin', 'umbratic')), join(f.app, 'umbratic'));
  const desktop = readFileSync(join(f.prefix, 'share', 'applications', 'umbratic.desktop'), 'utf8');
  assert.match(desktop, new RegExp(`^Exec="${join(f.app, 'umbratic').replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}" %U$`, 'm'));
  assert.match(desktop, /^Icon=umbratic$/m);
  assert.equal(readFileSync(join(f.prefix, 'share', 'icons', 'hicolor', '512x512', 'apps', 'umbratic.png'), 'utf8'), 'icon 1.0.0');
  assert.match(result.stdout, /Add .* to your PATH/);
  assert.match(result.stdout, /needs WebKitGTK 4\.1, GTK 3 and ALSA, which this computer lacks \(libwebkit2gtk-4\.1\.so\.0\)/);
  assert.deepEqual(readdirSync(join(f.prefix, 'lib')), ['umbratic']);
  f.assertData();
});

test('running it again replaces the previous version whole and keeps the data', {skip: !supported}, t => {
  const f = fixture(t);
  assert.equal(f.install(f.archive('1.0.0', {'removed-later.txt': 'old'})).status, 0);
  const result = f.install(f.archive('1.1.0'), {PATH: `${join(f.prefix, 'bin')}:${f.bin}:${process.env.PATH}`});
  assert.equal(result.status, 0, result.stderr);
  assert.equal(readFileSync(join(f.app, 'umbratic-engine'), 'utf8'), 'engine 1.1.0');
  assert.equal(existsSync(join(f.app, 'removed-later.txt')), false);
  assert.doesNotMatch(result.stdout, /PATH|WebKitGTK/);
  assert.deepEqual(readdirSync(join(f.prefix, 'lib')), ['umbratic']);
  f.assertData();
});

test('a download that does not match its digest changes nothing', {skip: !supported}, t => {
  const f = fixture(t);
  assert.equal(f.install(f.archive('1.0.0')).status, 0);
  const result = f.install({...f.archive('1.1.0'), sha256: '0'.repeat(64)});
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /does not match its SHA-256 digest/);
  assert.equal(readFileSync(join(f.app, 'umbratic'), 'utf8'), 'host 1.0.0');
  assert.deepEqual(readdirSync(join(f.prefix, 'lib')), ['umbratic']);
});

test('an unsupported CPU or an unknown option is refused', {skip: !supported}, t => {
  const f = fixture(t);
  const cpu = f.install(f.archive('1.0.0'), {TEST_MACHINE: 'riscv64'});
  assert.notEqual(cpu.status, 0);
  assert.match(cpu.stderr, /x86_64 and aarch64/);
  assert.notEqual(f.run(['--force']).status, 0);
  assert.equal(existsSync(f.app), false);
});

test('without overrides it installs the latest release, checked against the digest GitHub reports', {skip: !supported}, t => {
  const f = fixture(t);
  const built = f.archive('0.3.8');
  // GitHub's API lists each asset's name before its digest; another asset's digest must not be taken.
  const api = join(f.root, 'release.json');
  writeFileSync(api, JSON.stringify({tag_name: 'v0.3.8', name: 'Umbratic v0.3.8', assets: [
    {name: 'Umbratic-linux-arm64.tar.gz', uploader: {login: 'bot'}, digest: `sha256:${'1'.repeat(64)}`},
    {name: 'Umbratic-linux-x64.tar.gz', uploader: {login: 'bot', name: null}, digest: `sha256:${built.sha256}`},
  ]}, null, 2));
  f.write(join(f.bin, 'curl'), `#!/bin/bash
out=""; url="\${@: -1}"
while [[ $# -gt 0 ]]; do [[ "$1" == -o ]] && out="$2"; shift; done
echo "$url" >> "${join(f.root, 'requests')}"
case "$url" in
  https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/latest) cat "${api}" ;;
  https://github.com/Potirniche-Carmine/Umbratic/releases/download/v0.3.8/Umbratic-linux-*.tar.gz) cp "${built.file}" "$out" ;;
  *) exit 22 ;;
esac
`, true);
  const result = f.run();
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Installed Umbratic 0\.3\.8/);
  assert.equal(readFileSync(join(f.app, 'umbratic'), 'utf8'), 'host 0.3.8');
  assert.equal(readFileSync(join(f.root, 'requests'), 'utf8').trim().split('\n').length, 2);

  const arm = f.run([], {TEST_MACHINE: 'aarch64'});
  assert.notEqual(arm.status, 0);
  assert.match(arm.stderr, /does not match its SHA-256 digest .* expected 1{64}/, 'the arm64 archive is checked against the arm64 digest');
  assert.equal(readFileSync(join(f.app, 'umbratic'), 'utf8'), 'host 0.3.8');
});

test('--server installs that version alone, starts its engine once, and prints where it is', {skip: !supported}, t => {
  const f = fixture(t);
  // An engine that says where it is, records its running version, and keeps running under its own name.
  const makeEngine = version => `#!/bin/bash
printf '%s\\n' "${version}" > "$UMBRATIC_HOME/engine.version"
echo "{\\"url\\":\\"ws://127.0.0.1:4$$/ws\\",\\"key\\":\\"$UMBRATIC_ENGINE_KEY\\",\\"home\\":\\"$UMBRATIC_HOME\\",\\"version\\":\\"${version}\\"}"
exec -a "$0" sleep 30
`;
  const v38 = f.archive('0.3.8', {'umbratic-engine': makeEngine('0.3.8')});
  const v39 = f.archive('0.3.9', {'umbratic-engine': makeEngine('0.3.9')});
  const api38 = join(f.root, 'release-0.3.8.json');
  const api39 = join(f.root, 'release-0.3.9.json');
  writeFileSync(api38, JSON.stringify({tag_name: 'v0.3.8', assets: [{name: 'Umbratic-linux-x64.tar.gz', digest: `sha256:${v38.sha256}`}]}));
  writeFileSync(api39, JSON.stringify({tag_name: 'v0.3.9', assets: [{name: 'Umbratic-linux-x64.tar.gz', digest: `sha256:${v39.sha256}`}]}));
  f.write(join(f.bin, 'curl'), `#!/bin/bash
out=""; url="\${@: -1}"
while [[ $# -gt 0 ]]; do [[ "$1" == -o ]] && out="$2"; shift; done
echo "$url" >> "${join(f.root, 'requests')}"
case "$url" in
  https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/tags/v0.3.8) cat "${api38}" ;;
  https://github.com/Potirniche-Carmine/Umbratic/releases/download/v0.3.8/Umbratic-linux-x64.tar.gz) cp "${v38.file}" "$out" ;;
  https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/tags/v0.3.9) cat "${api39}" ;;
  https://github.com/Potirniche-Carmine/Umbratic/releases/download/v0.3.9/Umbratic-linux-x64.tar.gz) cp "${v39.file}" "$out" ;;
  *) exit 22 ;;
esac
`, true);
  const home = join(f.root, 'xdg');
  const serve = (version, ...extra) => f.run(['--server', version, ...extra], {XDG_DATA_HOME: home});
  const data = join(home, 'umbratic-server');
  t.after(() => { try { process.kill(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), 'SIGKILL'); } catch {} });

  const first = serve('v0.3.8');
  assert.equal(first.status, 0, first.stderr);
  const said = JSON.parse(first.stdout.trim().split('\n').at(-1));
  assert.match(said.key, /^[0-9a-f]{64}$/);
  assert.equal(said.home, data, 'the server keeps its own data, apart from a desktop install');
  assert.equal(said.version, '0.3.8');
  assert.equal(first.stdout.trim().split('\n').length, 1, 'only the address goes to standard output');
  assert.equal(readFileSync(join(f.app, '.version'), 'utf8').trim(), 'v0.3.8');
  assert.equal(readFileSync(join(data, 'engine.version'), 'utf8').trim(), '0.3.8');
  assert.ok(!existsSync(join(f.prefix, 'bin', 'umbratic')) && !existsSync(join(f.prefix, 'share', 'applications')), 'no menu entry or command');
  assert.equal(lstatSync(data).mode & 0o777, 0o700);

  // Again: the same engine, at the same address, and nothing downloaded.
  const again = serve('v0.3.8');
  assert.equal(again.status, 0, again.stderr);
  assert.deepEqual(JSON.parse(again.stdout.trim()), said);
  assert.equal(readFileSync(join(f.root, 'requests'), 'utf8').trim().split('\n').length, 2);

  // A version that cannot be had leaves the one running be.
  const missing = serve('v9.9.9');
  assert.notEqual(missing.status, 0);
  assert.match(missing.stderr, /Could not get Umbratic v9\.9\.9/);
  assert.deepEqual(JSON.parse(serve('v0.3.8').stdout.trim()), said);
  assert.match(serve('latest').stderr, /--server needs a version/);
  assert.match(serve('v0.3.8', '--bogus').stderr, /Unknown option/);

  // Automatic mode does NOT restart a running engine while engine.working is present.
  const firstPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  writeFileSync(join(data, 'engine.working'), 'working\n');
  const deferred = serve('v0.3.9');
  assert.equal(deferred.status, 0, deferred.stderr);
  assert.equal(JSON.parse(deferred.stdout.trim()).version, '0.3.8');
  assert.equal(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), firstPid);
  assert.equal(readFileSync(join(f.app, '.version'), 'utf8').trim(), 'v0.3.8');
  assert.equal(alive(firstPid), true);

  // Even if files already match v0.3.9, automatic mode keeps the working 0.3.8 engine running.
  writeFileSync(join(f.app, '.version'), 'v0.3.9\n');
  const deferredSameFiles = serve('v0.3.9');
  assert.equal(deferredSameFiles.status, 0, deferredSameFiles.stderr);
  assert.equal(JSON.parse(deferredSameFiles.stdout.trim()).version, '0.3.8');
  assert.equal(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), firstPid);
  assert.equal(alive(firstPid), true);

  // Forced --replace installs and restarts even while engine.working is present.
  writeFileSync(join(f.app, '.version'), 'v0.3.8\n');
  const replaced = serve('v0.3.9', '--replace');
  assert.equal(replaced.status, 0, replaced.stderr);
  const replacedSaid = JSON.parse(replaced.stdout.trim());
  assert.equal(replacedSaid.version, '0.3.9');
  const secondPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  assert.notEqual(secondPid, firstPid);
  assert.equal(waitDead(firstPid), true);
  assert.equal(readFileSync(join(f.app, '.version'), 'utf8').trim(), 'v0.3.9');
  assert.equal(readFileSync(join(data, 'engine.version'), 'utf8').trim(), '0.3.9');

  // When installed files already match v0.3.9 but the running engine reports 0.3.8 (stale process),
  // --replace restarts without re-downloading.
  const requestsBefore = readFileSync(join(f.root, 'requests'), 'utf8').trim().split('\n').length;
  writeFileSync(join(data, 'engine.version'), '0.3.8\n');
  const restarted = serve('v0.3.9', '--replace');
  assert.equal(restarted.status, 0, restarted.stderr);
  assert.equal(readFileSync(join(f.root, 'requests'), 'utf8').trim().split('\n').length, requestsBefore);
  const thirdPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  assert.notEqual(thirdPid, secondPid);
  assert.equal(waitDead(secondPid), true);
  assert.equal(readFileSync(join(data, 'engine.version'), 'utf8').trim(), '0.3.9');

  // Automatic mode restarts a stale engine when idle (no engine.working).
  rmSync(join(data, 'engine.working'), {force: true});
  writeFileSync(join(data, 'engine.version'), '0.3.8\n');
  const idleRestart = serve('v0.3.9');
  assert.equal(idleRestart.status, 0, idleRestart.stderr);
  const fourthPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  assert.notEqual(fourthPid, thirdPid);
  assert.equal(waitDead(thirdPid), true);
  assert.equal(readFileSync(join(data, 'engine.version'), 'utf8').trim(), '0.3.9');

  // If the running engine printed JSON without "version", serve adds engine.version to it.
  writeFileSync(join(data, 'engine.json'), JSON.stringify({url: 'ws://127.0.0.1:41111/ws', key: said.key}) + '\n');
  writeFileSync(join(data, 'engine.version'), '0.3.8\n');
  writeFileSync(join(data, 'engine.working'), 'working\n');
  const injected = serve('v0.3.9');
  assert.equal(injected.status, 0, injected.stderr);
  assert.equal(JSON.parse(injected.stdout.trim()).version, '0.3.8');
  rmSync(join(data, 'engine.working'), {force: true});

  // Uninstalling stops the server's engine too.
  const pid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  assert.equal(f.run(['--uninstall'], {XDG_DATA_HOME: home}).status, 0);
  assert.equal(waitDead(pid), true);
  f.assertData();
});

test('--server treats an engine without engine.version as possibly working in automatic mode, and replaces it with --replace', {skip: !supported}, t => {
  const f = fixture(t);
  const makeEngine = version => `#!/bin/bash
printf '%s\\n' "${version}" > "$UMBRATIC_HOME/engine.version"
echo "{\\"url\\":\\"ws://127.0.0.1:4$$/ws\\",\\"key\\":\\"$UMBRATIC_ENGINE_KEY\\",\\"home\\":\\"$UMBRATIC_HOME\\",\\"version\\":\\"${version}\\"}"
exec -a "$0" sleep 30
`;
  const v38 = f.archive('0.3.8', {'umbratic-engine': makeEngine('0.3.8')});
  const v39 = f.archive('0.3.9', {'umbratic-engine': makeEngine('0.3.9')});
  const api38 = join(f.root, 'release-0.3.8.json');
  const api39 = join(f.root, 'release-0.3.9.json');
  writeFileSync(api38, JSON.stringify({tag_name: 'v0.3.8', assets: [{name: 'Umbratic-linux-x64.tar.gz', digest: `sha256:${v38.sha256}`}]}));
  writeFileSync(api39, JSON.stringify({tag_name: 'v0.3.9', assets: [{name: 'Umbratic-linux-x64.tar.gz', digest: `sha256:${v39.sha256}`}]}));
  f.write(join(f.bin, 'curl'), `#!/bin/bash
out=""; url="\${@: -1}"
while [[ $# -gt 0 ]]; do [[ "$1" == -o ]] && out="$2"; shift; done
case "$url" in
  https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/tags/v0.3.8) cat "${api38}" ;;
  https://github.com/Potirniche-Carmine/Umbratic/releases/download/v0.3.8/Umbratic-linux-x64.tar.gz) cp "${v38.file}" "$out" ;;
  https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/tags/v0.3.9) cat "${api39}" ;;
  https://github.com/Potirniche-Carmine/Umbratic/releases/download/v0.3.9/Umbratic-linux-x64.tar.gz) cp "${v39.file}" "$out" ;;
  *) exit 22 ;;
esac
`, true);
  const home = join(f.root, 'xdg-old');
  const data = join(home, 'umbratic-server');
  const serve = (version, ...extra) => f.run(['--server', version, ...extra], {XDG_DATA_HOME: home});
  t.after(() => { try { process.kill(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), 'SIGKILL'); } catch {} });

  // Start an older engine and simulate one that predates engine.version / engine.working.
  const first = serve('v0.3.8');
  assert.equal(first.status, 0, first.stderr);
  const oldPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  rmSync(join(data, 'engine.version'), {force: true});
  rmSync(join(data, 'engine.working'), {force: true});

  // Automatic mode keeps the old engine running and reports its version from engine.json.
  const keepOld = serve('v0.3.9');
  assert.equal(keepOld.status, 0, keepOld.stderr);
  assert.equal(JSON.parse(keepOld.stdout.trim()).version, '0.3.8');
  assert.equal(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), oldPid);
  assert.equal(readFileSync(join(f.app, '.version'), 'utf8').trim(), 'v0.3.8');
  assert.equal(alive(oldPid), true);

  // If engine.json also omits "version", automatic mode reports "unknown".
  const oldJson = JSON.parse(readFileSync(join(data, 'engine.json'), 'utf8'));
  delete oldJson.version;
  writeFileSync(join(data, 'engine.json'), JSON.stringify(oldJson) + '\n');
  const keepUnknown = serve('v0.3.9');
  assert.equal(keepUnknown.status, 0, keepUnknown.stderr);
  assert.equal(JSON.parse(keepUnknown.stdout.trim()).version, 'unknown');
  assert.equal(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), oldPid);
  assert.equal(alive(oldPid), true);

  // Forced --replace replaces the old engine with v0.3.9.
  const replaced = serve('v0.3.9', '--replace');
  assert.equal(replaced.status, 0, replaced.stderr);
  assert.equal(JSON.parse(replaced.stdout.trim()).version, '0.3.9');
  const newPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  assert.notEqual(newPid, oldPid);
  assert.equal(waitDead(oldPid), true);
  assert.equal(readFileSync(join(f.app, '.version'), 'utf8').trim(), 'v0.3.9');
  assert.equal(readFileSync(join(data, 'engine.version'), 'utf8').trim(), '0.3.9');
});

test('--server re-checks engine.working after downloading and leaves an active engine running', {skip: !supported}, t => {
  const f = fixture(t);
  const makeEngine = version => `#!/bin/bash
printf '%s\\n' "${version}" > "$UMBRATIC_HOME/engine.version"
echo "{\\"url\\":\\"ws://127.0.0.1:4$$/ws\\",\\"key\\":\\"$UMBRATIC_ENGINE_KEY\\",\\"home\\":\\"$UMBRATIC_HOME\\",\\"version\\":\\"${version}\\"}"
exec -a "$0" sleep 30
`;
  const v38 = f.archive('0.3.8', {'umbratic-engine': makeEngine('0.3.8')});
  const v39 = f.archive('0.3.9', {'umbratic-engine': makeEngine('0.3.9')});
  const api38 = join(f.root, 'release-0.3.8.json');
  const api39 = join(f.root, 'release-0.3.9.json');
  const home = join(f.root, 'xdg-race');
  const data = join(home, 'umbratic-server');
  const hook = join(f.root, 'mark-working-on-download');
  writeFileSync(api38, JSON.stringify({tag_name: 'v0.3.8', assets: [{name: 'Umbratic-linux-x64.tar.gz', digest: `sha256:${v38.sha256}`}]}));
  writeFileSync(api39, JSON.stringify({tag_name: 'v0.3.9', assets: [{name: 'Umbratic-linux-x64.tar.gz', digest: `sha256:${v39.sha256}`}]}));
  f.write(join(f.bin, 'curl'), `#!/bin/bash
out=""; url="\${@: -1}"
while [[ $# -gt 0 ]]; do [[ "$1" == -o ]] && out="$2"; shift; done
case "$url" in
  https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/tags/v0.3.8) cat "${api38}" ;;
  https://github.com/Potirniche-Carmine/Umbratic/releases/download/v0.3.8/Umbratic-linux-x64.tar.gz) cp "${v38.file}" "$out" ;;
  https://api.github.com/repos/Potirniche-Carmine/Umbratic/releases/tags/v0.3.9) cat "${api39}" ;;
  https://github.com/Potirniche-Carmine/Umbratic/releases/download/v0.3.9/Umbratic-linux-x64.tar.gz)
    if [[ -e "${hook}" ]]; then printf 'working\\n' > "${join(data, 'engine.working')}"; fi
    cp "${v39.file}" "$out" ;;
  *) exit 22 ;;
esac
`, true);
  const serve = (version, ...extra) => f.run(['--server', version, ...extra], {XDG_DATA_HOME: home});
  t.after(() => { try { process.kill(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), 'SIGKILL'); } catch {} });

  const first = serve('v0.3.8');
  assert.equal(first.status, 0, first.stderr);
  const firstPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  assert.equal(existsSync(join(data, 'engine.working')), false);

  // Trigger engine.working creation during the v0.3.9 download.
  writeFileSync(hook, '1\n');
  const raced = serve('v0.3.9');
  assert.equal(raced.status, 0, raced.stderr);
  assert.equal(JSON.parse(raced.stdout.trim()).version, '0.3.8');
  assert.equal(Number(readFileSync(join(data, 'engine.pid'), 'utf8')), firstPid);
  assert.equal(alive(firstPid), true);
  assert.equal(readFileSync(join(f.app, '.version'), 'utf8').trim(), 'v0.3.9', 'new files are installed for next time');
  assert.match(raced.stderr, /became active during download/);

  // Explicit --replace restarts the engine immediately.
  const replaced = serve('v0.3.9', '--replace');
  assert.equal(replaced.status, 0, replaced.stderr);
  assert.equal(JSON.parse(replaced.stdout.trim()).version, '0.3.9');
  const secondPid = Number(readFileSync(join(data, 'engine.pid'), 'utf8'));
  assert.notEqual(secondPid, firstPid);
  assert.equal(waitDead(firstPid), true);
  assert.equal(readFileSync(join(data, 'engine.version'), 'utf8').trim(), '0.3.9');
});

function alive(pid) {
  try { process.kill(pid, 0); } catch { return false; }
  const stat = spawnSync('ps', ['-p', String(pid), '-o', 'stat='], {encoding: 'utf8'}).stdout.trim();
  return stat.length > 0 && !stat.startsWith('Z');
}

function waitDead(pid) {
  for (let tries = 0; tries < 50 && alive(pid); tries++) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
  return !alive(pid);
}

test('--uninstall removes the app, the command, the menu entry and the icon, and keeps the data', {skip: !supported}, t => {
  const f = fixture(t);
  assert.equal(f.install(f.archive('1.0.0')).status, 0);
  const result = f.run(['--uninstall']);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(existsSync(f.app), false);
  assert.throws(() => lstatSync(join(f.prefix, 'bin', 'umbratic')));
  assert.equal(existsSync(join(f.prefix, 'share', 'applications', 'umbratic.desktop')), false);
  assert.equal(existsSync(join(f.prefix, 'share', 'icons', 'hicolor', '512x512', 'apps', 'umbratic.png')), false);
  assert.match(result.stdout, /still in/);
  f.assertData();
});
