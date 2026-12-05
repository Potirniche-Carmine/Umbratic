# Umbratic in a browser

The same interface as the Mac app (`packages/app`), built for a browser with React Native for Web. The engine serves it.

```sh
npm run build:web        # writes build/web/index.html and build/web/umbratic.js
npm run web              # builds, then starts the engine serving build/web
```

The engine prints the address to open, `http://127.0.0.1:<port>/#<token>`. `src/index.tsx` reads the token from the
fragment and connects to `ws://<the same host>/ws?token=<token>` (`wss` on https).

`build.mjs` points `react-native` at `react-native-web`, inlines `.png` files, and patches React Native for Web's style
compiler in two places: `flex: 0` keeps React Native's meaning, and "System" is the font stack the page names.
Nothing in this folder is imported by the interface; DOM code lives only here.
