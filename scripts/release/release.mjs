// What a release holds: macOS (Apple silicon + Intel) and Windows (ARM64 + x64).
export const targets = ['macos-arm64', 'macos-x64', 'windows-arm64', 'windows-x64'];
export const archiveName = target => `Umbratic-${target}.${target.startsWith('macos-') ? 'tar.gz' : 'zip'}`;
// The update archive and the installer for one target.
export const packageNames = target => target.startsWith('macos-')
  ? [archiveName(target), `Umbratic-${target}.dmg`] : [archiveName(target), `Umbratic-${target}-setup.exe`];
// Each is uploaded with its SHA-256 beside it: the in-app updater prefers the digest GitHub reports for an
// asset and falls back to the .sha256 file.
export const assetNames = target => packageNames(target).flatMap(name => [name, `${name}.sha256`]);
export const releaseAssetNames = targets.flatMap(assetNames);
