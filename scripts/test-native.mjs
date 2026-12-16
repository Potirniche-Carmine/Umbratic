// Compiles and runs each shared C++ header test in tests/native/*.test.cpp, and on a Mac each test of the Mac's own
// code in tests/native/*.test.mm.
import {spawnSync} from 'node:child_process';
import {mkdtempSync, readdirSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const directory = join(root, 'tests', 'native');
const mac = process.platform === 'darwin';
const tests = readdirSync(directory).filter(name => name.endsWith('.test.cpp') || (mac && name.endsWith('.test.mm'))).sort();
if (!tests.length) throw new Error('No native tests were found.');
const windows = process.platform === 'win32';
const stage = mkdtempSync(join(tmpdir(), 'umbratic-native-tests-'));
const run = (command, args) => spawnSync(command, args, {cwd: stage, stdio: 'inherit'});
let failed = 0;
try {
  for (const [index, name] of tests.entries()) {
    const source = join(directory, name);
    // Avoid names containing "update"/"install" on Windows, which trip UAC installer detection without a manifest.
    const program = join(stage, `case-${index}${windows ? '.exe' : ''}`);
    // The tests rely on assert, so they are built without NDEBUG.
    const compiled = windows ? run('cl', ['/nologo', '/std:c++17', '/EHsc', '/W3', `/Fo:${stage}\\`, `/Fe:${program}`, source])
      : mac ? run('xcrun', ['clang++', '-std=c++17', '-Wall', '-Wextra', ...(name.endsWith('.mm') ? ['-fobjc-arc', '-framework', 'AppKit'] : []), source, '-o', program])
        : run(process.env.CXX || 'c++', ['-std=c++17', '-Wall', '-Wextra', source, '-o', program]);
    if (compiled.error?.code === 'ENOENT') {
      throw new Error(windows ? 'cl.exe was not found. Run this from a Developer PowerShell for Visual Studio.' : 'A C++17 compiler was not found.');
    }
    const passed = compiled.status === 0 && run(program, []).status === 0;
    console.log(`${passed ? '✔' : '✖'} ${name}`);
    if (!passed) failed++;
  }
} catch (error) {
  console.error(error.message);
  failed++;
} finally {
  try { rmSync(stage, {recursive: true, force: true, maxRetries: 5, retryDelay: 100}); } catch {}
}
if (failed) console.error(`${failed} native test ${failed === 1 ? 'file' : 'files'} failed.`);
process.exit(failed ? 1 : 0);
