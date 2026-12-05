# Umbratic in a browser

The same interface as the Mac app (`packages/app`), built for a browser with React Native for Web. The engine serves it.

```sh
npm run build:web        # writes build/web/index.html and build/web/umbratic.js
npm run preview          # builds, then starts the engine serving build/web
```

The engine prints the address to open, `http://127.0.0.1:<port>/#<key>`. `src/index.tsx` reads the key of that launch
from the fragment, which a browser never sends anywhere, and connects to `ws://<the same host>/ws` (`wss` on https);
everything on the socket is sealed with that key (`packages/app/src/link.ts`).

`src/shortcuts.ts` is the browser's half of the keyboard shortcuts: it names every key press as a chord the way the Mac
host does and offers it to the interface (`packages/app/src/keys.ts`) before the page's own views see it. A browser
keeps a few chords for itself whatever a page does (Ctrl+N, Ctrl+T and Ctrl+W in Chrome, for example).

`build.mjs` points `react-native` at `react-native-web`, inlines `.png` files, and patches React Native for Web's style
compiler in two places: `flex: 0` keeps React Native's meaning, and "System" is the font stack the page names.
Nothing in this folder is imported by the interface; DOM code lives only here.
