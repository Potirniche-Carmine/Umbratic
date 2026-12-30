// Builds the interface for a browser.
//   node apps/web/build.mjs [--watch]              build/web: index.html and umbratic.js, which the engine serves
//   node apps/web/build.mjs --names                 the same unminified, for scripts/perf-ui.mjs --profile
//   node apps/web/build.mjs --demo [--out DIR]     build/demo, or DIR: the website's demo (src/demo)
// The demo is umbratic-demo.js, the licenses of the packages inside it in umbratic-demo.notices.txt, and in build/demo
// a page to look at it with. The website keeps its copy of the first two in assets/app.
import {build, context} from 'esbuild';
import {existsSync, mkdirSync, readFileSync, writeFileSync} from 'node:fs';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const here = dirname(fileURLToPath(import.meta.url)), root = resolve(here, '../..');
const args = process.argv.slice(2);
const watch = args.includes('--watch');
const demo = args.includes('--demo');
const at = args.indexOf('--out');
const out = at >= 0 && args[at + 1] ? resolve(process.cwd(), args[at + 1]) : resolve(root, demo ? 'build/demo' : 'build/web');

// The font stack the interface asks for as "System": San Francisco on a Mac, the system's own elsewhere.
const FONTS = '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", Roboto, Helvetica, Arial, sans-serif';

// React Native lays `flex: 0` out at the size of its content; React Native for Web hands it to CSS, where it is no
// size at all. Built with React Native's meaning. The same file names the system font stack, which is set here.
const styleCompiler = {
  name: 'style-compiler',
  setup(build) {
    build.onLoad({filter: /react-native-web[\\/]dist[\\/]exports[\\/]StyleSheet[\\/]compiler[\\/]createReactDOMStyle\.js$/}, args => {
      let source = readFileSync(args.path, 'utf8');
      const flex = '} else {\n        resolvedStyle.flex = value;';
      const stack = `var SYSTEM_FONT_STACK = '-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,Helvetica,Arial,sans-serif';`;
      if (!source.includes(flex) || !source.includes(stack)) throw new Error('React Native for Web compiles styles differently now: see styleCompiler in apps/web/build.mjs.');
      source = source.replace(flex, "} else if (value === 0) {\n        resolvedStyle.flexGrow = 0; resolvedStyle.flexShrink = 0; resolvedStyle.flexBasis = 'auto';\n      " + flex);
      source = source.replace(stack, `var SYSTEM_FONT_STACK = ${JSON.stringify(FONTS)};`);
      return {loader: 'js', contents: source};
    });
  },
};

// In the demo the interface's engine is the one in src/demo, which answers in the page.
const demoEngine = {
  name: 'demo-engine',
  setup(build) {
    build.onResolve({filter: /^\.\/engine$/}, args => (/packages[\\/]app[\\/]src[\\/]useEngine\.ts$/.test(args.importer)
      ? {path: resolve(here, 'src/demo/engine.ts')} : undefined));
  },
};

const options = {
  entryPoints: [resolve(here, demo ? 'src/demo/index.tsx' : 'src/index.tsx')],
  outfile: resolve(out, demo ? 'umbratic-demo.js' : 'umbratic.js'),
  absWorkingDir: root, bundle: true, format: 'iife', platform: 'browser', target: ['es2020', 'safari15'],
  minify: !watch && !args.includes('--names'), sourcemap: watch ? 'inline' : false, legalComments: 'none', logLevel: 'info', metafile: demo,
  jsx: 'automatic',
  resolveExtensions: ['.web.tsx', '.web.ts', '.web.js', '.tsx', '.ts', '.mjs', '.js', '.json'],
  mainFields: ['browser', 'module', 'main'],
  alias: {'react-native': 'react-native-web'},
  loader: {'.png': 'dataurl'},
  define: {'process.env.NODE_ENV': watch ? '"development"' : '"production"', __DEV__: String(watch), global: 'globalThis'},
  plugins: demo ? [styleCompiler, demoEngine] : [styleCompiler],
};

const page = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Umbratic</title>
<style>
html, body, #root { height: 100%; margin: 0; background: #ffffff; }
body { font-family: ${FONTS}; -webkit-font-smoothing: antialiased; overflow: hidden; }
#root { display: flex; }
input, textarea { outline: none; }
::selection { background: rgba(98, 168, 238, 0.30); }
</style>
</head>
<body>
<div id="root"></div>
<script src="umbratic.js"></script>
</body>
</html>
`;

// The demo as the website holds it, to look at without the site: a frame of the site's size on a gray page.
const demoPage = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Umbratic demo</title>
<style>
body { margin: 0; padding: 48px 24px; background: #f3f3f1; font-family: ${FONTS}; }
[data-umbratic-frame] { max-width: 1320px; margin: auto; border-radius: 14px; overflow: hidden; box-shadow: 0 24px 60px -30px #0005; }
[data-umbratic-app] { display: none; height: 720px; }
[data-umbratic-frame="running"] [data-umbratic-app] { display: flex; }
[data-umbratic-frame="running"] p { display: none; }
input, textarea { outline: none; }
</style>
<script src="umbratic-demo.js" defer></script>
</head>
<body>
<div data-umbratic-frame><p>The demo starts on a window at least 900 pixels wide.</p><div data-umbratic-app></div></div>
</body>
</html>
`;

/** The license of each package bundled into the demo, as the package states it. */
function notices(metafile) {
  const packages = new Map();
  for (const input of Object.keys(metafile.inputs)) {
    const found = /^(.*node_modules[\\/](?:@[^\\/]+[\\/])?[^\\/]+)[\\/]/.exec(input);
    if (!found) continue;
    const dir = resolve(root, found[1]);
    if (packages.has(dir)) continue;
    const manifest = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8'));
    const named = ['LICENSE', 'LICENSE.md', 'LICENSE.txt', 'license', 'license.md', 'LICENCE'].map(name => join(dir, name)).find(existsSync);
    packages.set(dir, {name: manifest.name, version: manifest.version, license: manifest.license ?? 'See the package',
      text: named ? readFileSync(named, 'utf8').trim() : null});
  }
  const sorted = [...packages.values()].sort((a, b) => a.name.localeCompare(b.name));
  return ['The Umbratic demo (umbratic-demo.js) includes these open-source packages, under their own licenses.', '',
    ...sorted.flatMap(item => [`${'-'.repeat(78)}`, `${item.name} ${item.version} (${item.license})`, '', ...(item.text ? [item.text, ''] : [])])].join('\n') + '\n';
}

mkdirSync(out, {recursive: true});
if (!demo) writeFileSync(resolve(out, 'index.html'), page);
else if (out === resolve(root, 'build/demo')) writeFileSync(resolve(out, 'index.html'), demoPage);
if (watch) { const watcher = await context(options); await watcher.watch(); }
else {
  const result = await build(options);
  if (demo) writeFileSync(resolve(out, 'umbratic-demo.notices.txt'), notices(result.metafile));
}
