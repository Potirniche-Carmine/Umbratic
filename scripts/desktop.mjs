import {spawnSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const [operation, ...arguments_] = process.argv.slice(2);
try {
  if (!['build', 'install', 'package'].includes(operation)) throw new Error('Choose build, install, or package.');
  if (arguments_.length && (arguments_.length !== 2 || arguments_[0] !== '--arch' || !['x64', 'arm64'].includes(arguments_[1]))) {
    throw new Error('Optional argument: --arch x64 or --arch arm64');
  }
  const windowsArchitecture = (process.env.PROCESSOR_ARCHITEW6432 || process.env.PROCESSOR_ARCHITECTURE || '').toLowerCase();
  const hostArchitecture = process.platform !== 'win32' ? process.arch
    : windowsArchitecture === 'arm64' ? 'arm64'
      : ['amd64', 'x64'].includes(windowsArchitecture) ? 'x64' : process.arch;
  const architecture = arguments_[1] || hostArchitecture;
  const run = (command, args, env = process.env) => {
    const result = spawnSync(command, args, {cwd: root, stdio: 'inherit', env});
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(`${command} failed (${result.status ?? result.signal}).`);
  };
  if (process.platform === 'darwin') {
    const cross = architecture !== process.arch;
    if (operation === 'install') {
      if (cross) throw new Error('Install the build that matches this Mac.');
      run('bash', ['scripts/install-macos.sh']);
    } else {
      const env = {...process.env, UMBRATIC_BUILD_ARCH: architecture, UMBRATIC_PACKAGE_ARCH: architecture,
        ...(cross ? {UMBRATIC_MACOS_APP_SOURCE: `${root}macos/build/macos-${architecture}/Umbratic.app`} : {})};
      run('bash', ['scripts/build-macos.sh'], env);
      if (operation === 'package') run('bash', ['scripts/package-macos.sh'], env);
    }
  } else if (process.platform === 'win32') {
    // A module path inherited from PowerShell 7 hides Windows PowerShell's own
    // modules (Get-FileHash among them); without it the child builds its default.
    const environment = Object.fromEntries(Object.entries(process.env).filter(([key]) => key.toLowerCase() !== 'psmodulepath'));
    const invoke = (script, extra = []) => run('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', `scripts/windows/${script}.ps1`, '-Architecture', architecture, ...extra], environment);
    if (operation === 'install') invoke('install', ['-Build', '-Launch']);
    else {
      invoke('build', [
        ...(process.env.UMBRATIC_SKIP_DEPENDENCIES === '1' ? ['-SkipNpmInstall'] : []),
        ...(process.env.UMBRATIC_SKIP_TESTS === '1' ? ['-SkipTests'] : []),
      ]);
      if (operation === 'package') {
        invoke('package');
        invoke('setup');
      }
    }
  } else {
    throw new Error('Native Umbratic builds require macOS or Windows. Run npm run typecheck and npm run test:ui on this platform.');
  }
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
