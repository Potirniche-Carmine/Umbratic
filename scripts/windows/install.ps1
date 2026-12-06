[CmdletBinding()]
param(
    [switch]$Build,
    [switch]$Launch,
    [switch]$Register,
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release',
    [string]$PackageDirectory,
    [ValidateSet('x64', 'arm64')][string]$Architecture
)
$ErrorActionPreference = 'Stop'
if (-not $Architecture) {
    $osArch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
    $Architecture = if ($osArch -eq 'arm64') { 'arm64' } else { 'x64' }
}
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$tempStage = $null
try {
    if ($Build) {
        & (Join-Path $PSScriptRoot 'build.ps1') -Configuration $Configuration -Architecture $Architecture
        if (-not $Register) {
            $localRoot = Join-Path $root '.build\local'
            New-Item -ItemType Directory -Path $localRoot -Force | Out-Null
            $tempStage = Join-Path $localRoot ('install-' + [guid]::NewGuid().ToString('N'))
            & (Join-Path $PSScriptRoot 'package.ps1') -Configuration $Configuration -Architecture $Architecture -LocalStage $tempStage
            $PackageDirectory = Join-Path $tempStage 'Package'
        }
    }
    if (-not $PackageDirectory -and (Test-Path (Join-Path $PSScriptRoot 'Package\AppxManifest.xml'))) {
        $PackageDirectory = Join-Path $PSScriptRoot 'Package'
    }
    if (-not $PackageDirectory) {
        $staged = Join-Path $root ".build\windows\release-stage-$Architecture\Package"
        if (-not $Register -and (Test-Path (Join-Path $staged 'umbratic-desktop.txt'))) {
            $PackageDirectory = $staged
        }
    }
    if ($PackageDirectory) {
        $manifest = Get-Item (Join-Path $PackageDirectory 'AppxManifest.xml')
        $dependencyRoot = Join-Path (Split-Path $PackageDirectory -Parent) 'Dependencies'
    } else {
        $manifests = @(Get-ChildItem (Join-Path $root 'apps\windows\Umbratic.Package') -Recurse -Filter AppxManifest.xml -ErrorAction SilentlyContinue)
        $manifest = $manifests | Where-Object {
            if ($_.FullName -notmatch "[\\/]$Configuration[\\/]") { return $false }
            try {
                [xml]$layoutManifest = Get-Content -Raw $_.FullName
                $executable = $layoutManifest.Package.Applications.Application.Executable
                return $layoutManifest.Package.Identity.ProcessorArchitecture -eq $Architecture -and $executable -and (Test-Path (Join-Path $_.DirectoryName $executable))
            } catch { return $false }
        } | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        $dependencyRoot = Join-Path $root '.build\windows\packages'
    }
    if (-not $manifest) { throw 'No compiled package layout found. Run scripts/windows/build.ps1 (or install.ps1 -Build) first.' }
    [xml]$layout = Get-Content -Raw $manifest.FullName
    $relativeExecutable = [string]$layout.Package.Applications.Application.Executable
    if (-not (Test-Path (Join-Path $manifest.DirectoryName $relativeExecutable))) {
        throw 'Package layout is incomplete: the declared executable is missing.'
    }
    $packageArchitecture = [string]$layout.Package.Identity.ProcessorArchitecture
    $hostArchitecture = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    if ($packageArchitecture -eq 'arm64' -and $hostArchitecture -ne 'Arm64') {
        throw 'This package needs Windows on ARM64. Download the x64 package for an Intel or AMD PC.'
    }
    $localData = [Environment]::GetFolderPath('LocalApplicationData')
    $roamingData = [Environment]::GetFolderPath('ApplicationData')
    $dataRoot = if ($env:UMBRATIC_HOME) { $env:UMBRATIC_HOME } else { Join-Path $roamingData 'Umbratic' }
    if (-not [IO.Path]::IsPathRooted($dataRoot)) { throw 'UMBRATIC_HOME must be an absolute directory.' }
    $destination = Join-Path $localData 'Programs\Umbratic\app'
    $backup = Join-Path $localData 'Programs\Umbratic\app.previous'
    $isDesktopLayout = Test-Path -LiteralPath (Join-Path $manifest.DirectoryName 'umbratic-desktop.txt')

    if ($Register -or -not $isDesktopLayout) {
        $developerMode = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock' -ErrorAction SilentlyContinue).AllowDevelopmentWithoutDevLicense
        if ($developerMode -ne 1) {
            throw 'Registering an unsigned MSIX layout requires Developer Mode, or run scripts/windows/package.ps1 first to install the desktop layout without Developer Mode.'
        }
        $dependencies = Get-ChildItem $dependencyRoot -Recurse -Include '*.appx', '*.msix' -ErrorAction SilentlyContinue | Where-Object { $_.FullName -match "[\\/]($packageArchitecture|neutral)[\\/]" }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        foreach ($dependency in $dependencies) {
            $archive = [IO.Compression.ZipFile]::OpenRead($dependency.FullName)
            try {
                $entry = $archive.GetEntry('AppxManifest.xml')
                if (-not $entry) { throw "Dependency package has no manifest: $($dependency.FullName)" }
                $reader = [IO.StreamReader]::new($entry.Open())
                try { [xml]$dependencyManifest = $reader.ReadToEnd() } finally { $reader.Dispose() }
                $identity = $dependencyManifest.Package.Identity
                $alreadyInstalled = Get-AppxPackage -Name $identity.Name | Where-Object {
                    [version]$_.Version -ge [version]$identity.Version -and
                    ($_.Architecture.ToString() -eq $packageArchitecture -or $_.Architecture.ToString() -eq 'Neutral')
                } | Select-Object -First 1
                if (-not $alreadyInstalled) { Add-AppxPackage -Path $dependency.FullName -ForceApplicationShutdown }
            } finally { $archive.Dispose() }
        }
    }

    Get-Process -Name 'Umbratic', 'umbratic-engine' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
    $installed = Get-AppxPackage -Name Umbratic -ErrorAction SilentlyContinue
    $previousManifest = if ($installed) { Join-Path $installed.InstallLocation 'AppxManifest.xml' } else { $null }
    if ($installed) { $installed | Remove-AppxPackage }
    New-Item -ItemType Directory -Path (Split-Path $destination -Parent) -Force | Out-Null
    if (Test-Path $backup) { Remove-Item $backup -Recurse -Force }
    if (Test-Path $destination) { Move-Item $destination $backup }
    try {
        New-Item -ItemType Directory -Path $destination -Force | Out-Null
        Copy-Item (Join-Path $manifest.DirectoryName '*') -Destination $destination -Recurse -Force
        $installedExe = Join-Path $destination $relativeExecutable
        $nativeDirectory = Split-Path $installedExe -Parent
        [IO.File]::WriteAllText((Join-Path $nativeDirectory 'umbratic-root.txt'), [IO.Path]::GetFullPath($dataRoot), [Text.UTF8Encoding]::new($false))
        if ($Register -or -not $isDesktopLayout) {
            Add-AppxPackage -Register (Join-Path $destination 'AppxManifest.xml') -ForceApplicationShutdown
            $package = Get-AppxPackage -Name Umbratic
            if (-not $package) { throw 'Umbratic registration did not return an installed package.' }
            Write-Host "Installed Umbratic ($($package.PackageFullName)). App: $destination. Data: $dataRoot"
            if ($Launch) { Start-Process explorer.exe "shell:AppsFolder\$($package.PackageFamilyName)!App" }
        } else {
            Write-Host "Installed Umbratic desktop app. App: $destination. Data: $dataRoot"
            if ($Launch) { Start-Process -FilePath $installedExe }
        }
    } catch {
        if (Test-Path $destination) { Remove-Item $destination -Recurse -Force }
        if (Test-Path $backup) { Move-Item $backup $destination }
        if ($previousManifest -and (Test-Path $previousManifest)) { Add-AppxPackage -Register $previousManifest -ErrorAction Continue }
        throw
    }
    if (Test-Path $backup) { Remove-Item $backup -Recurse -Force }
} finally {
    if ($tempStage -and (Test-Path -LiteralPath $tempStage)) {
        Remove-Item -LiteralPath $tempStage -Recurse -Force -ErrorAction SilentlyContinue
    }
}
