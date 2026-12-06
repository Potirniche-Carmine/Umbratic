// What a release holds: macOS (Apple silicon + Intel) and Windows (ARM64 + x64).
export const targets = ['macos-arm64', 'macos-x64', 'windows-arm64', 'windows-x64'];
export const archiveName = target => `Umbratic-${target}.${target.startsWith('macos-') ? 'tar.gz' : 'zip'}`;
// The update archive and the installer for one target.
export const packageNames = target => target.startsWith('macos-')
  ? [archiveName(target), `Umbratic-${target}.dmg`] : [archiveName(target), `Umbratic-${target}-setup.exe`];
// GitHub reports each uploaded asset's SHA-256 digest natively, which the in-app updater verifies.
export const releaseAssetNames = targets.flatMap(packageNames);
