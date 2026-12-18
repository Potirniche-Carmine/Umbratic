# Signs the Windows release package that the build job zipped without signing, and zips it again.
# The release workflow runs it in the only job that can sign, so it runs no npm, node or cargo: it unpacks the zip
# the way the app's updater does, checks the layout, signs Umbratic's own code and writes the release zip.
# Then setup.ps1 -Sign builds and signs the installer from the same stage.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Architecture,
    [Parameter(Mandatory)][string]$Archive
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
Import-Module (Join-Path $root 'apps\windows\Umbratic\Updater\update-core.psm1') -Force -DisableNameChecking
. (Join-Path $PSScriptRoot 'release-archive.ps1')
$version = Get-StableVersion (Get-Content -Raw (Join-Path $root 'package.json') | ConvertFrom-Json).version
$archive = (Resolve-Path -LiteralPath $Archive).ProviderPath
if ([IO.Path]::GetFileName($archive) -cne "Umbratic-windows-$Architecture.zip") { throw "Expected Umbratic-windows-$Architecture.zip, not $archive." }
$stage = Join-Path $root ".build\windows\release-stage-$Architecture"
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
Expand-UpdateArchive $archive $stage
Assert-DesktopLayout (Test-UpdateLayout $stage $Architecture $version)
Invoke-StageSigning $stage
$zip = New-ReleaseArchive $stage $Architecture (Join-Path $root 'dist\packages')
Write-Host "Release package: $zip"
