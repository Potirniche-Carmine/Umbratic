const path = require('path');
const {getDefaultConfig, mergeConfig} = require('@react-native/metro-config');
const root = __dirname;
const defaults = getDefaultConfig(root);
module.exports = mergeConfig(defaults, {
  resolver: {
    platforms: ['macos', 'ios', 'native'],
    sourceExts: [...defaults.resolver.sourceExts, 'mjs'],
    // The Mac app runs React Native macOS; the interface imports plain `react-native`.
    resolveRequest(context, moduleName, platform) {
      if (platform === 'macos' && (moduleName === 'react-native' || moduleName.startsWith('react-native/'))) {
        moduleName = moduleName.replace(/^react-native/, 'react-native-macos');
      }
      return context.resolveRequest(context, moduleName, platform);
    },
    blockList: ['target', 'build', 'dist', 'macos/Pods', 'macos/build'].map(directory =>
      new RegExp(`^${path.resolve(root, directory).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[/\\\\].*`)),
  },
  watchFolders: [path.resolve(root, 'packages')],
});
