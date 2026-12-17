import {spawnSync} from 'node:child_process';
import {mkdirSync} from 'node:fs';
import {homedir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
function defaultDevHome() {
  if (process.platform === 'darwin') return join(homedir(), 'Library', 'Application Support', 'Umbratic-Dev');
  if (process.platform === 'win32') return join(process.env.APPDATA || homedir(), 'Umbratic-Dev');
  return join(process.env.XDG_DATA_HOME || join(homedir(), '.local', 'share'), 'umbratic-dev');
}

const devHome = process.env.UMBRATIC_HOME || defaultDevHome();
mkdirSync(devHome, {recursive: true});
const env = {...process.env, UMBRATIC_HOME: devHome};
const run = (command, args) => {
  const result = spawnSync(command, args, {cwd: root, stdio: 'inherit', env});
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
};

run(process.execPath, ['apps/web/build.mjs']);
run('cargo', ['run', '--release', '-p', 'umbratic-engine', '--', '--web', 'build/web', '--port', '4317']);
