const isWindows = process.platform === 'win32';
// React Native macOS reads its project from the ios entry; Windows uses ./apps/windows.
module.exports = {
  reactNativePath: isWindows ? './node_modules/react-native' : './node_modules/react-native-macos',
  project: isWindows ? {windows: {sourceDir: './apps/windows'}}
    : {macos: {sourceDir: './macos'}, ios: {sourceDir: './macos'}},
  dependencies: {'react-native-windows': {platforms: {macos: null, ios: null, android: null}}},
};
