// The Mac app is the only native project. React Native macOS reads its project from the ios entry,
// so both name ./macos.
module.exports = {
  reactNativePath: './node_modules/react-native-macos',
  project: {macos: {sourceDir: './macos'}, ios: {sourceDir: './macos'}},
};
