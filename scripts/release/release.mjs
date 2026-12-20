// What a release holds: macOS (Apple silicon + Intel), Windows (ARM64 + x64) and Linux (arm64 + x64).
export const targets = ['macos-arm64', 'macos-x64', 'windows-arm64', 'windows-x64', 'linux-arm64', 'linux-x64'];
export const archiveName = target => `Umbratic-${target}.${target.startsWith('windows-') ? 'zip' : 'tar.gz'}`;
// The update archive and the installer for one target. Linux has no installer: scripts/install-linux.sh and the
// AUR package (packaging/aur) install its archive.
export const packageNames = target => target.startsWith('macos-') ? [archiveName(target), `Umbratic-${target}.dmg`]
  : target.startsWith('windows-') ? [archiveName(target), `Umbratic-${target}-setup.exe`] : [archiveName(target)];
// GitHub reports each uploaded asset's SHA-256 digest natively, which the in-app updater, the Linux install script
// and the AUR package verify.
export const releaseAssetNames = targets.flatMap(packageNames);
