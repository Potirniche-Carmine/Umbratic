// Builds the interface for a browser into build/web: index.html and umbratic.js. The engine serves that folder.
//   node apps/web/build.mjs [--watch]
import {build, context} from 'esbuild';
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';
import {dirname, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const here = dirname(fileURLToPath(import.meta.url)), root = resolve(here, '../..');
const out = resolve(root, 'build/web');
const watch = process.argv.includes('--watch');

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

const options = {
  entryPoints: [resolve(here, 'src/index.tsx')],
  outfile: resolve(out, 'umbratic.js'),
  absWorkingDir: root, bundle: true, format: 'iife', platform: 'browser', target: ['es2020', 'safari15'],
  minify: !watch, sourcemap: watch ? 'inline' : false, legalComments: 'none', logLevel: 'info',
  jsx: 'automatic',
  resolveExtensions: ['.web.tsx', '.web.ts', '.web.js', '.tsx', '.ts', '.mjs', '.js', '.json'],
  mainFields: ['browser', 'module', 'main'],
  alias: {'react-native': 'react-native-web'},
  loader: {'.png': 'dataurl'},
  define: {'process.env.NODE_ENV': watch ? '"development"' : '"production"', __DEV__: String(watch), global: 'globalThis'},
  plugins: [styleCompiler],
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

mkdirSync(out, {recursive: true});
writeFileSync(resolve(out, 'index.html'), page);
if (watch) { const watcher = await context(options); await watcher.watch(); }
else await build(options);
