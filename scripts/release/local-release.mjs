import assert from 'node:assert/strict';
import {spawn, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync} from 'node:fs';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {packageNames, releaseAssetNames, targets as releaseTargets} from './release.mjs';
import {checkVersion, repositoryRoot, validateVersion} from './version.mjs';

// Releases are GitHub Releases of the source repository itself, tagged vX.Y.Z.
export const distributionRepository = 'Potirniche-Carmine/Umbratic';
const architectures = ['arm64', 'x64'];
const defaultNotaryProfile = 'Umbratic';
const fallbackNotaryProfiles = ['Umbratic', 'Relua'];
const sourceMarker = /<!-- umbratic-source: ([a-f0-9]{40}) -->/;

export const help = `Usage: npm run release -- VERSION [--arch arm64|x64] [--skip-build] [--rebuild] [--no-upload] [--unsigned] [--prebuilt] [--publish]

Builds Umbratic for both CPU types of this computer's system (macOS or Windows; on Linux, for this
computer's CPU type only), checks each package, and adds the installers and update archives to the
draft release vVERSION in ${distributionRepository}. Run it on the Mac, on the Windows PC and on a
Linux PC of each CPU type, in any order, from the same commit. The draft stays private until you pass --publish. Pushing the tag vVERSION does all
of this on GitHub instead (.github/workflows/release.yml; see "Releasing" in README.md).

VERSION must be the app's current version. Change it first with: npm run version:prepare -- VERSION
Run it from a clean checkout of main or release/VERSION (or of the tag vVERSION on one of them),
with the commit pushed, and with the release notes in docs/releases/VERSION.md.
--arch        build and upload one CPU type only
--skip-build  upload the packages this command already built for this version and commit
--rebuild     rebuild packages even if they were already built for this version and commit
--no-upload   build and check the packages without contacting GitHub
--unsigned    build development packages without signing or notarization (Linux packages are never signed)
--prebuilt    build nothing: upload all ${releaseAssetNames.length} files already in dist/packages, built elsewhere
              (the release workflow's last step)
--publish     make the draft public once all ${releaseAssetNames.length} files are present

Mac packages are signed with the Developer ID Application certificate in your keychain and
notarized with the notarytool keychain profile "${defaultNotaryProfile}" (falling back to "Relua" if present).
Set UMBRATIC_MACOS_SIGN_IDENTITY or UMBRATIC_NOTARY_PROFILE to choose others. Windows packages are
signed with the Azure Artifact Signing account "Relua" and certificate profile "ReluaPublicTrust"
through the signed-in Azure CLI (az login); set UMBRATIC_WINDOWS_SIGN_ACCOUNT,
UMBRATIC_WINDOWS_SIGN_PROFILE or UMBRATIC_WINDOWS_SIGN_ENDPOINT to choose others. GitHub is
reached through the signed-in gh CLI (gh auth login).`;

export function parseArgs(args) {
  const options = {};
  for (let index = 0; index < args.length; index++) {
    const value = args[index];
    const flag = {'--publish': 'publish', '--skip-build': 'skipBuild', '--rebuild': 'rebuild', '--no-upload': 'noUpload', '--unsigned': 'unsigned', '--prebuilt': 'prebuilt'}[value];
    if (flag) { assert.ok(!options[flag], `Repeated option: ${value}`); options[flag] = true; }
    else if (value === '--arch') {
      assert.ok(!options.architecture && architectures.includes(args[++index]), 'Use --arch arm64 or --arch x64, once.');
      options.architecture = args[index];
    } else {
      assert.ok(!value.startsWith('-'), `Unknown option: ${value}`);
      assert.ok(!options.version, 'Provide one version.');
      options.version = validateVersion(value);
    }
  }
  assert.ok(options.version, 'Provide the version to release, such as 1.2.3.');
  assert.ok(!(options.publish && options.noUpload), '--publish cannot be combined with --no-upload.');
  assert.ok(!(options.skipBuild && options.rebuild), '--skip-build cannot be combined with --rebuild.');
  assert.ok(!options.prebuilt || !['architecture', 'skipBuild', 'rebuild', 'unsigned'].some(key => options[key]), '--prebuilt uploads every system\'s signed packages; it takes no --arch, --skip-build, --rebuild or --unsigned.');
  return options;
}

// A Linux PC builds for its own CPU type only (scripts/build-linux.sh does not cross-compile).
export function localTargets(platform, architecture, machine = process.arch) {
  const system = {darwin: 'macos', win32: 'windows', linux: 'linux'}[platform];
  assert.ok(system, 'Umbratic releases are built on macOS, Windows or Linux.');
  if (system === 'linux') {
    assert.ok(architectures.includes(machine), `Linux packages are built for arm64 or x64, not ${machine}.`);
    assert.ok(!architecture || architecture === machine, `This Linux PC builds ${machine} packages only. Build ${architecture} on a ${architecture} Linux PC.`);
    return [`linux-${machine}`];
  }
  return (architecture ? [architecture] : architectures).map(value => `${system}-${value}`);
}

export const packageDirectory = (root, _target) => join(root, 'dist/packages');

function execute(program, args, {cwd, env, capture = false} = {}) {
  const result = spawnSync(program, args, {cwd, env: {...process.env, ...env}, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'pipe'] : 'inherit'});
  if (result.error) throw new Error(`Could not run ${program}: ${result.error.message}`);
  if (result.status !== 0) throw new Error(`${program} ${args[0] ?? ''} failed${capture ? `: ${(result.stderr || result.stdout).trim().slice(-4000)}` : '.'}`);
  return result.stdout ?? '';
}

function executeAsync(program, args, {cwd, env, capture = false} = {}) {
  return new Promise((resolvePromise, reject) => {
    const child = spawn(program, args, {cwd, env: {...process.env, ...env}, stdio: capture ? ['ignore', 'pipe', 'pipe'] : 'inherit'});
    let stdout = '', stderr = '';
    if (capture) {
      child.stdout.setEncoding('utf8');
      child.stderr.setEncoding('utf8');
      child.stdout.on('data', chunk => { stdout += chunk; });
      child.stderr.on('data', chunk => { stderr += chunk; });
    }
    child.on('error', error => reject(new Error(`Could not run ${program}: ${error.message}`)));
    child.on('close', (status, signal) => {
      if (status !== 0) {
        const detail = capture ? `: ${(stderr || stdout).trim().slice(-4000)}` : signal ? ` (signal ${signal}).` : '.';
        reject(new Error(`${program} ${args[0] ?? ''} failed${detail}`));
      } else {
        resolvePromise(stdout);
      }
    });
  });
}

// The certificate and notary credentials stay in the keychain; only their names are passed on.
function macSigning(run, env) {
  let identity = env.UMBRATIC_MACOS_SIGN_IDENTITY;
  if (!identity) {
    const found = [...run('/usr/bin/security', ['find-identity', '-v', '-p', 'codesigning'], {capture: true}).matchAll(/^\s*\d+\)\s+([0-9A-F]{40})\s+"(Developer ID Application: [^"]+)"/gm)];
    assert.equal(found.length, 1, found.length ? 'Several Developer ID Application certificates are in the keychain. Set UMBRATIC_MACOS_SIGN_IDENTITY to the one to use.'
      : 'No Developer ID Application certificate is in the keychain. Install it, or pass --unsigned for a development package.');
    identity = found[0][1];
  }
  const candidates = env.UMBRATIC_NOTARY_PROFILE ? [env.UMBRATIC_NOTARY_PROFILE] : fallbackNotaryProfiles;
  let profile = null;
  for (const candidate of candidates) {
    try { run('/usr/bin/xcrun', ['notarytool', 'history', '--keychain-profile', candidate], {capture: true}); profile = candidate; break; }
    catch { /* try next fallback profile */ }
  }
  if (!profile) {
    const wanted = env.UMBRATIC_NOTARY_PROFILE || defaultNotaryProfile;
    throw new Error(`Notarization needs the keychain profile "${wanted}". Create it once with:\n  xcrun notarytool store-credentials ${wanted} --apple-id YOUR_APPLE_ID --team-id YOUR_TEAM_ID\nIt asks for an app-specific password from account.apple.com. Or pass --unsigned for a development package.`);
  }
  return {UMBRATIC_MACOS_SIGN_IDENTITY: identity, UMBRATIC_NOTARY_PROFILE: profile};
}

// A module path inherited from PowerShell 7 hides Windows PowerShell's own modules.
const windowsEnv = () => Object.fromEntries(Object.keys(process.env).filter(key => key.toLowerCase() === 'psmodulepath').map(key => [key, undefined]));

// Authentication is the signed-in Azure CLI; sign.ps1 -Check names whatever is missing.
function windowsSigning(run, root) {
  try { run('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', 'scripts/windows/sign.ps1', '-Check'], {cwd: root, env: windowsEnv(), capture: true}); }
  catch (error) { throw new Error(`${error.message.replace(/^[^:]*failed: /, '')}\nOr pass --unsigned for a development package.`); }
  return {};
}

const unsignedEnvironment = {UMBRATIC_MACOS_SIGN_IDENTITY: undefined, UMBRATIC_NOTARY_PROFILE: undefined};

function buildWindowsTarget(target, first, {root, run, signed}) {
  const architecture = target.split('-')[1];
  const env = {...windowsEnv(), UMBRATIC_RELEASE: '1'}, sign = signed ? ['-Sign'] : [];
  const script = (name, extra = []) => run('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', `scripts/windows/${name}.ps1`, '-Architecture', architecture, ...extra], {cwd: root, env});
  script('build', first ? [] : ['-SkipNpmInstall', '-SkipTests']);
  script('package', sign);
  script('setup', sign);
}

function checkedPackages(root, target) {
  return packageNames(target).map(name => {
    const file = join(packageDirectory(root, target), name);
    assert.ok(existsSync(file) && existsSync(`${file}.sha256`), `Missing package: ${file}`);
    const sha256 = createHash('sha256').update(readFileSync(file)).digest('hex');
    assert.equal(readFileSync(`${file}.sha256`, 'utf8').trim().split(/\s+/)[0].toLowerCase(), sha256, `Checksum mismatch for ${name}.`);
    return {name, file, size: statSync(file).size, sha256};
  });
}

function hasMatchingPackage(root, target, stampPath, identity) {
  if (!existsSync(stampPath) || readFileSync(stampPath, 'utf8') !== identity) return false;
  try { checkedPackages(root, target); return true; }
  catch { return false; }
}

export async function release(options, dependencies = {}) {
  const root = dependencies.root ?? repositoryRoot, run = dependencies.run ?? execute, log = dependencies.log ?? console.log;
  const runAsync = dependencies.runAsync ?? (dependencies.run ? async (...args) => dependencies.run(...args) : executeAsync);
  const platform = dependencies.platform ?? process.platform;
  const targets = options.prebuilt ? releaseTargets : localTargets(platform, options.architecture, dependencies.machine);
  const current = checkVersion(root), tag = `v${options.version}`;
  assert.equal(options.version, current, `The app is at version ${current}. To change it, run: npm run version:prepare -- ${options.version}`);
  const notesFile = join(root, `docs/releases/${options.version}.md`);
  assert.ok(existsSync(notesFile) && readFileSync(notesFile, 'utf8').trim(), `Write the release notes in docs/releases/${options.version}.md first.`);
  const git = args => run('git', args, {cwd: root, capture: true}).trim();
  assert.equal(git(['status', '--porcelain']), '', 'Commit your changes (or remove untracked files) before releasing.');
  const branch = git(['branch', '--show-current']), commit = git(['rev-parse', 'HEAD']);
  const branches = ['main', `release/${options.version}`];
  // The release workflow checks out the tag itself, which main or release/VERSION on GitHub must hold.
  const tagged = () => {
    try { return git(['rev-parse', '--verify', '--quiet', `refs/tags/${tag}^{commit}`]) === commit; }
    catch { return false; }
  };
  const onReleaseBranch = () => git(['branch', '--remotes', '--contains', commit, '--list', ...branches.map(name => `origin/${name}`)]) !== '';
  assert.ok(branches.includes(branch) || (!branch && tagged() && onReleaseBranch()),
    `Release from main or release/${options.version}, or from the ${tag} tag on one of them, not ${branch || 'a detached checkout'}.`);
  const gh = args => run('gh', [...args, '--repo', distributionRepository], {cwd: root, capture: true});
  const draft = () => {
    let text;
    try { text = gh(['release', 'view', tag, '--json', 'isDraft,assets,body,url']); }
    catch (error) { if (/release not found/i.test(error.message)) return null; throw error; }
    const found = JSON.parse(text);
    assert.equal(found.isDraft, true, `${tag} is already published. Published versions are never replaced; release a new version.`);
    const source = sourceMarker.exec(found.body ?? '')?.[1];
    assert.equal(source, commit, `The ${tag} draft was started from commit ${source?.slice(0, 7) ?? 'unknown'}, but this checkout is at ${commit.slice(0, 7)}. Check out the same commit on both computers, or delete the draft and start again.`);
    return found;
  };
  // Fail on a published version or a mismatched draft before spending time on the build.
  let existing = options.noUpload ? null : draft();

  const mac = platform === 'darwin', linux = platform === 'linux', signed = !options.unsigned && !linux;
  const stamp = target => join(root, '.build/release-stamps', `${target}.json`);
  const identity = JSON.stringify({version: options.version, commit, signed});
  const toBuild = [];
  for (const target of options.prebuilt ? [] : targets) {
    if (options.skipBuild) {
      assert.ok(existsSync(stamp(target)) && readFileSync(stamp(target), 'utf8') === identity, `No ${signed ? 'signed ' : ''}${target} package was built for ${tag} at this commit. Run again without --skip-build.`);
    } else if (!options.rebuild && hasMatchingPackage(root, target, stamp(target), identity)) {
      log(`Reusing ${target} package from this commit.`);
    } else {
      toBuild.push(target);
    }
  }
  // Unsigned packages ignore any signing settings in the environment.
  const signing = signed && toBuild.length
    ? (mac ? macSigning(run, dependencies.env ?? process.env) : windowsSigning(run, root))
    : unsignedEnvironment;
  if (!signed && !linux && options.publish) log(mac ? 'These Mac packages are not signed; macOS will refuse to open them on other Macs.'
    : 'These Windows packages are not signed; Windows will warn people who download them.');
  const staging = join(root, '.build', `release-${options.version}-${Date.now()}`);
  mkdirSync(staging, {recursive: true});
  try {
    if (mac) {
      // Build each CPU sequentially so Xcode and Cargo do not contend, and start packaging + notarizing
      // as soon as each build finishes so Apple notarizes both architectures concurrently.
      const pendingPackages = [];
      let buildError = null;
      try {
        for (const [index, target] of toBuild.entries()) {
          const architecture = target.split('-')[1];
          log(`Building ${target}…`);
          // The checks run once, with the first build.
          const quick = index === 0 ? {} : {UMBRATIC_SKIP_TESTS: '1'};
          // The build signs ad hoc; packaging signs the final bundle with the Developer ID and notarizes it.
          await runAsync('bash', ['scripts/build-macos.sh'], {cwd: root, env: {UMBRATIC_BUILD_ARCH: architecture, UMBRATIC_RELEASE: '1', ...quick, ...unsignedEnvironment}});
          log(`Packaging ${target}…`);
          pendingPackages.push((async () => {
            await runAsync('bash', ['scripts/package-macos.sh'], {cwd: root, env: {UMBRATIC_PACKAGE_ARCH: architecture, ...signing}});
            const packages = packageDirectory(root, target);
            await runAsync('bash', ['scripts/ci/verify-macos-install.sh', join(packages, `Umbratic-${target}.dmg`), join(packages, `Umbratic-${target}.tar.gz`), join(staging, `verify-${target}`)], {cwd: root});
            mkdirSync(join(root, '.build/release-stamps'), {recursive: true});
            writeFileSync(stamp(target), identity);
          })());
        }
      } catch (error) {
        buildError = error;
      }
      const settled = await Promise.allSettled(pendingPackages);
      if (buildError) throw buildError;
      const failed = settled.find(result => result.status === 'rejected');
      if (failed) throw failed.reason;
    } else if (linux) {
      for (const target of toBuild) {
        log(`Building ${target}…`);
        await runAsync('bash', ['scripts/build-linux.sh'], {cwd: root, env: {UMBRATIC_RELEASE: '1'}});
        // The checksum beside the archive, as scripts/package-macos.sh writes one.
        const archive = join(packageDirectory(root, target), packageNames(target)[0]);
        if (existsSync(archive)) writeFileSync(`${archive}.sha256`, `${createHash('sha256').update(readFileSync(archive)).digest('hex')}  ${packageNames(target)[0]}\n`);
        mkdirSync(join(root, '.build/release-stamps'), {recursive: true});
        writeFileSync(stamp(target), identity);
      }
    } else {
      for (const [index, target] of toBuild.entries()) {
        log(`Building ${target}…`);
        buildWindowsTarget(target, index === 0, {root, run, signed});
        mkdirSync(join(root, '.build/release-stamps'), {recursive: true});
        writeFileSync(stamp(target), identity);
      }
    }
    const packages = targets.flatMap(target => checkedPackages(root, target));
    if (options.noUpload) {
      for (const item of packages) log(item.file);
      return {tag, commit, packages, uploaded: false};
    }

    if (!existing) {
      // Publishing creates the tag at this commit, so GitHub must already have it.
      assert.ok(git(['branch', '--remotes', '--contains', commit]), `Push ${branch} first: GitHub tags ${tag} at commit ${commit.slice(0, 7)}, which it does not have yet.`);
      const body = join(staging, 'notes.md');
      writeFileSync(body, `${readFileSync(notesFile, 'utf8').trimEnd()}\n\n<!-- umbratic-source: ${commit} -->\n`);
      // A pushed tag is used as it is: creating one at a commit whose history changes workflow files needs a
      // permission GitHub's Actions token never has.
      gh(['release', 'create', tag, '--draft', ...(tagged() ? ['--verify-tag'] : ['--target', commit]), '--title', `Umbratic ${tag}`, '--notes-file', body]);
    }
    log(`Uploading ${packages.length} files to the ${tag} draft…`);
    gh(['release', 'upload', tag, ...packages.map(item => item.file), '--clobber']);
    existing = draft();
    assert.ok(existing, 'The draft release disappeared during the upload.');
    for (const item of packages) {
      const asset = existing.assets.find(value => value.name === item.name);
      assert.ok(asset && asset.size === item.size && (!asset.digest || asset.digest === `sha256:${item.sha256}`), `The uploaded ${item.name} does not match the local package.`);
    }
    const present = new Set(existing.assets.map(asset => asset.name));
    const missing = releaseAssetNames.filter(name => !present.has(name));
    if (options.publish) {
      assert.deepEqual(missing, [], `Not published: the draft still needs ${missing.join(', ')}. Run this command on the other computers first.`);
      assert.deepEqual([...present].sort(), [...releaseAssetNames].sort(), 'Not published: the draft contains unexpected files. Review it on GitHub.');
      gh(['release', 'edit', tag, '--draft=false', '--latest']);
      const url = `https://github.com/${distributionRepository}/releases/tag/${tag}`;
      log(`Published ${tag}: ${url}`);
      return {tag, commit, packages, uploaded: true, published: true, missing, url};
    }
    log(`Draft ${tag}: ${existing.url}`);
    const publishWith = options.prebuilt ? 'its Publish release button' : `npm run release -- ${options.version} --skip-build --publish`;
    log(missing.length ? `Still needed: ${missing.join(', ')}` : `All ${releaseAssetNames.length} files are present. Review the draft, then publish with ${publishWith}.`);
    return {tag, commit, packages, uploaded: true, published: false, missing, url: existing.url};
  } finally {
    rmSync(staging, {recursive: true, force: true});
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const args = process.argv.slice(2);
    if (!args.length || args.some(value => ['--help', '-h'].includes(value))) console.log(help);
    else await release(parseArgs(args));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
