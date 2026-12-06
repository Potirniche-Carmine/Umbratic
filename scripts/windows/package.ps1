[CmdletBinding()]
param(
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release',
    [ValidateSet('x64', 'arm64')][string]$Architecture,
    [string]$LocalStage,
    [switch]$Sign
)
$ErrorActionPreference = 'Stop'
if (-not $Architecture) {
    $osArch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
    $Architecture = if ($osArch -eq 'arm64') { 'arm64' } else { 'x64' }
}
. (Join-Path $PSScriptRoot 'package-validation.ps1')
function Read-PackageIdentity([string]$Path) {
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        $entry = $archive.GetEntry('AppxManifest.xml')
        if (-not $entry) { throw "Dependency has no AppxManifest.xml: $Path" }
        $reader = [IO.StreamReader]::new($entry.Open())
        try { [xml]$document = $reader.ReadToEnd() } finally { $reader.Dispose() }
        return $document.Package.Identity
    } finally { $archive.Dispose() }
}
function Find-MakePri {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $candidate = Get-ChildItem -LiteralPath $kits -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' -and [version]$_.Name -ge [version]'10.0.22621.0' } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object {
            foreach ($archDir in @('x64', 'arm64')) {
                $path = Join-Path $_.FullName "$archDir\makepri.exe"
                if (Test-Path -LiteralPath $path) { return $path }
            }
        } | Select-Object -First 1
    if (-not $candidate) { throw 'Windows 11 SDK makepri.exe (10.0.22621 or newer) was not found.' }
    return $candidate
}
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$manifests = @(Get-ChildItem (Join-Path $root 'apps\windows\Umbratic.Package') -Recurse -Filter AppxManifest.xml)
$manifest = $manifests | Where-Object {
    if ($_.FullName -notmatch "[\\/]$Configuration[\\/]") { return $false }
    try {
        [xml]$xml = Get-Content -Raw $_.FullName
        $executable = $xml.Package.Applications.Application.Executable
        return $xml.Package.Identity.ProcessorArchitecture -eq $Architecture -and $executable -and (Test-Path (Join-Path $_.DirectoryName $executable))
    } catch { return $false }
} | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $manifest) { throw 'No complete compiled Windows package layout found. Run scripts/windows/build.ps1 first.' }
[xml]$layout = Get-Content -Raw $manifest.FullName
$expectedVersion = (Get-Content -Raw (Join-Path $root 'package.json') | ConvertFrom-Json).version + '.0'
if ($layout.Package.Identity.Version -ne $expectedVersion) { throw 'App version does not match package.json; rebuild the app.' }
$nativeExecutable = Join-Path $manifest.DirectoryName $layout.Package.Applications.Application.Executable
$nativeDir = Split-Path $nativeExecutable -Parent
$engineBinary = Join-Path $nativeDir 'umbratic-engine.exe'
if (-not (Test-Path -LiteralPath $engineBinary)) { throw 'The package is missing umbratic-engine.exe beside Umbratic.exe.' }
$embeddedBundle = Join-Path $nativeDir 'Bundle\index.windows.bundle'
if (-not (Test-Path -LiteralPath $embeddedBundle)) { throw 'The package is missing the embedded JavaScript bundle beside the executable.' }
foreach ($helper in @('update-helper.ps1', 'update-core.psm1')) {
    $bundledHelper = Join-Path $nativeDir "Updater\$helper"
    $sourceHelper = Join-Path $root "apps\windows\Umbratic\Updater\$helper"
    if (-not (Test-Path -LiteralPath $bundledHelper) -or (Get-FileHash -LiteralPath $bundledHelper).Hash -ne (Get-FileHash -LiteralPath $sourceHelper).Hash) {
        throw 'The package is missing the current trusted update helper; rebuild the app.'
    }
}
$nativeRuntime = @(Get-ChildItem $manifest.DirectoryName -Recurse -Filter Microsoft.ReactNative.dll)
if (-not $nativeRuntime.Count) { throw 'The package is missing Microsoft.ReactNative.dll.' }
Assert-PeArchitecture $nativeExecutable $Architecture
Assert-PeArchitecture $engineBinary $Architecture
foreach ($runtime in $nativeRuntime) { Assert-PeArchitecture $runtime.FullName $Architecture }

$stage = Join-Path $root ".build\windows\release-stage-$Architecture"
$output = Join-Path $root 'dist\packages'
if ($LocalStage) {
    $stage = [IO.Path]::GetFullPath($LocalStage)
    $scratch = [IO.Path]::GetFullPath((Join-Path $root '.build\local')) + '\'
    if (-not $stage.StartsWith($scratch, [StringComparison]::OrdinalIgnoreCase) -or (Test-Path -LiteralPath $stage)) {
        throw 'The local layout needs a new folder in .build/local.'
    }
} elseif (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Path (Join-Path $stage 'Package') -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $stage "Dependencies\$Architecture") -Force | Out-Null
New-Item -ItemType Directory -Path $output -Force | Out-Null
Copy-Item (Join-Path $manifest.DirectoryName '*') -Destination (Join-Path $stage 'Package') -Recurse -Force
$dependencies = Get-ChildItem (Join-Path $root '.build\windows\packages') -Recurse -Include '*.appx', '*.msix' | Where-Object { $_.FullName -match "[\\/]Dependencies[\\/]($Architecture|neutral)[\\/]" }
Add-Type -AssemblyName System.IO.Compression.FileSystem
$identities = @($dependencies | ForEach-Object { Read-PackageIdentity $_.FullName })
foreach ($required in @($layout.Package.Dependencies.PackageDependency)) {
    if (-not $required -or -not $required.Name) { continue }
    $minimumVersion = if ($required.MinVersion) { [version]$required.MinVersion } else { [version]'0.0.0.0' }
    $matching = @($identities | Where-Object {
        $_.Name -eq $required.Name -and [version]$_.Version -ge $minimumVersion -and
        ($_.ProcessorArchitecture -eq $Architecture -or $_.ProcessorArchitecture -eq 'neutral') -and
        (-not $required.Publisher -or $_.Publisher -eq $required.Publisher)
    })
    if (-not $matching.Count) { throw "Package declares missing $Architecture runtime framework: $($required.Name) >= $($required.MinVersion)" }
}
foreach ($dependency in $dependencies) { Copy-Item $dependency.FullName (Join-Path $stage "Dependencies\$Architecture") -Force }
$noticeTarget = if ($Architecture -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
& node (Join-Path $root 'scripts\collect-notices.mjs') (Join-Path $stage 'Package\Notices') --target $noticeTarget
if ($LASTEXITCODE -ne 0) { throw 'Could not collect dependency notices for the release package.' }
Copy-Item (Join-Path $PSScriptRoot 'install.ps1') (Join-Path $stage 'install.ps1')
@"
Umbratic for Windows ($Architecture)

Requires Windows 10 2004 or newer. No Node, Rust, or Visual Studio is needed.
Extract this ZIP, open PowerShell in the extracted folder, and run:

  powershell.exe -ExecutionPolicy Bypass -File .\install.ps1 -Launch

This installs Umbratic into %LOCALAPPDATA%\Programs\Umbratic\app.
Umbratic keeps all data in UMBRATIC_HOME, or in %APPDATA%\Umbratic when unset.
"@ | Set-Content (Join-Path $stage 'README.txt') -Encoding UTF8
$nativeCount = Initialize-DevelopmentLayout (Join-Path $stage 'Package') $Architecture
. (Join-Path $PSScriptRoot 'desktop-layout.ps1')
$makePri = Find-MakePri
Initialize-DesktopLayout $stage $Architecture $makePri
Write-Host "Validated $nativeCount native PE files and all manifest activation paths for $Architecture."
if ($Sign) {
    # Microsoft's runtime files keep their own signatures; only unsigned code is signed.
    $unsigned = @(Get-ChildItem (Join-Path $stage 'Package') -Recurse -File -Force | Where-Object {
        $_.Extension -in '.dll', '.exe' -and (Get-AuthenticodeSignature -LiteralPath $_.FullName).Status -ne 'Valid'
    } | ForEach-Object FullName)
    if ($unsigned.Count) { & (Join-Path $PSScriptRoot 'sign.ps1') -Path $unsigned }
    else { Write-Host 'Every native file is already signed.' }
}
if ($LocalStage) { return }
$zip = Join-Path $output "Umbratic-windows-$Architecture.zip"
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
# ZIP supports timestamps 1980 through 2107; clamp staged copies so Compress-Archive never rejects epoch files.
$zipMinimum = [datetime]::new(1980, 1, 2)
$zipMaximum = [datetime]::new(2107, 12, 30)
Get-ChildItem $stage -Recurse -Force | ForEach-Object {
    if ($_.LastWriteTime -lt $zipMinimum) { $_.LastWriteTime = $zipMinimum }
    elseif ($_.LastWriteTime -gt $zipMaximum) { $_.LastWriteTime = $zipMaximum }
}
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -CompressionLevel Optimal
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText("$zip.sha256", "$hash  Umbratic-windows-$Architecture.zip`n", [Text.Encoding]::ASCII)
Write-Host "Release package: $zip"
