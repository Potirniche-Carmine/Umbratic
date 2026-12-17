const isWindows = process.platform === 'win32';
// The iPhone app (ios/) runs React Native itself: its Podfile and scripts set UMBRATIC_IOS=1. Otherwise React Native
// macOS reads its project from the ios entry, and Windows uses ./apps/windows.
const iphone = process.env.UMBRATIC_IOS === '1';
module.exports = {
  reactNativePath: isWindows || iphone ? './node_modules/react-native' : './node_modules/react-native-macos',
  project: isWindows ? {windows: {sourceDir: './apps/windows'}}
    : iphone ? {ios: {sourceDir: './ios'}}
      : {macos: {sourceDir: './macos'}, ios: {sourceDir: './macos'}},
  dependencies: {
    'react-native-windows': {platforms: {macos: null, ios: null, android: null}},
    ...(iphone ? {'react-native-macos': {platforms: {ios: null, android: null}}} : {}),
  },
};
