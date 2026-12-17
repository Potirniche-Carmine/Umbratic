const path = require('path');
const {getDefaultConfig, mergeConfig} = require('@react-native/metro-config');
const root = __dirname;
const defaults = getDefaultConfig(root);
module.exports = mergeConfig(defaults, {
  resolver: {
    platforms: ['macos', 'windows', 'ios', 'native'],
    sourceExts: [...defaults.resolver.sourceExts, 'mjs'],
    // The desktop apps run React Native macOS or Windows; the interface imports plain `react-native`.
    resolveRequest(context, moduleName, platform) {
      if (platform === 'macos' && (moduleName === 'react-native' || moduleName.startsWith('react-native/'))) {
        moduleName = moduleName.replace(/^react-native/, 'react-native-macos');
      }
      if (platform === 'windows' && (moduleName === 'react-native' || moduleName.startsWith('react-native/'))) {
        moduleName = moduleName.replace(/^react-native/, 'react-native-windows');
      }
      return context.resolveRequest(context, moduleName, platform);
    },
    blockList: ['target', 'build', 'dist', 'artifacts', 'relay', 'macos/Pods', 'macos/build', 'ios/Pods', 'ios/build', 'apps/windows/Umbratic/Bundle', 'apps/windows/Umbratic.Package/AppPackages', 'apps/windows/Umbratic.Package/bin', 'apps/windows/Umbratic.Package/obj'].map(directory =>
      new RegExp(`^${path.resolve(root, directory).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[/\\\\].*`)),
  },
  watchFolders: [path.resolve(root, 'packages')],
});
