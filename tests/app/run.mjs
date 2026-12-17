// Runs the interface's behaviour tests (tests/app/*.test.mjs) with Node's own test runner. The modules they test are
// TypeScript: each packages/app/src/*.ts is transpiled on its own into a throwaway folder first, as Relua does.
//   node tests/app/run.mjs
import {mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync} from 'node:fs';
import {spawnSync} from 'node:child_process';
import {tmpdir} from 'node:os';
import {delimiter, dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';
import ts from 'typescript';

const directory = new URL('./', import.meta.url);
const nodeModules = fileURLToPath(new URL('../../node_modules', import.meta.url));
const names = readdirSync(directory).filter(name => name.endsWith('.test.mjs')).sort();
if (!names.length) throw new Error('No interface tests were found.');
const stage = mkdtempSync(join(tmpdir(), 'umbratic-app-tests-'));
let status = 1;
try {
  const output = join(stage, 'packages/app/src');
  mkdirSync(output, {recursive: true});
  mkdirSync(join(stage, 'tests/app'), {recursive: true});
  const source = new URL('../../packages/app/src/', import.meta.url);
  // Every .ts file, in subfolders too (`remote/`), at the same relative path; .tsx stays out.
  const sources = readdirSync(source, {recursive: true}).map(name => String(name).replace(/\\/g, '/'));
  for (const name of sources.filter(name => name.endsWith('.ts') && !name.endsWith('.d.ts'))) {
    const result = ts.transpileModule(readFileSync(new URL(name, source), 'utf8'), {
      fileName: name, compilerOptions: {module: ts.ModuleKind.CommonJS, esModuleInterop: true, target: ts.ScriptTarget.ES2022, resolveJsonModule: true},
    });
    mkdirSync(dirname(join(output, name)), {recursive: true});
    writeFileSync(join(output, name.replace(/\.ts$/, '.js')), result.outputText);
  }
  for (const name of sources.filter(name => name.endsWith('.json'))) {
    mkdirSync(dirname(join(output, name)), {recursive: true});
    writeFileSync(join(output, name), readFileSync(new URL(name, source)));
  }
  for (const name of readdirSync(directory).filter(name => name.endsWith('.json'))) writeFileSync(join(stage, 'tests/app', name), readFileSync(new URL(name, directory)));
  const tests = names.map(name => {
    const path = join(stage, 'tests/app', name);
    const text = readFileSync(new URL(name, directory), 'utf8').replace(/(from\s+['"]\.\.?\/[^'"]+)\.ts(['"])/g, '$1.js$2');
    writeFileSync(path, text);
    return path;
  });
  const nodePath = process.env.NODE_PATH ? `${nodeModules}${delimiter}${process.env.NODE_PATH}` : nodeModules;
  const result = spawnSync(process.execPath, ['--test', ...tests], {stdio: 'inherit', env: {...process.env, NODE_PATH: nodePath}});
  if (result.error) throw result.error;
  status = result.status ?? 1;
} finally {
  rmSync(stage, {recursive: true, force: true});
}
process.exit(status);
