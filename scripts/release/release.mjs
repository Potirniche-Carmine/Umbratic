// What a release holds. Only the Mac is built today; the Windows names are kept so its packages can be added
// later without renaming anything (Umbratic-windows-<arch>.zip and -setup.exe).
export const targets = ['macos-arm64', 'macos-x64'];
export const archiveName = target => `Umbratic-${target}.${target.startsWith('macos-') ? 'tar.gz' : 'zip'}`;
// The update archive and the installer for one target.
export const packageNames = target => target.startsWith('macos-')
  ? [archiveName(target), `Umbratic-${target}.dmg`] : [archiveName(target), `Umbratic-${target}-setup.exe`];
// Each is uploaded with its SHA-256 beside it: the in-app updater prefers the digest GitHub reports for an
// asset and falls back to the .sha256 file.
export const assetNames = target => packageNames(target).flatMap(name => [name, `${name}.sha256`]);
export const releaseAssetNames = targets.flatMap(assetNames);
