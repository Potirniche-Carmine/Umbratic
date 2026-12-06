[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')][string]$Architecture,
    [string]$Stage,
    [string]$Compiler,
    [switch]$Sign
)
$ErrorActionPreference = 'Stop'
if (-not $Architecture) {
    $osArch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
    $Architecture = if ($osArch -eq 'arm64') { 'arm64' } else { 'x64' }
}
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
if (-not $Stage) { $Stage = Join-Path $root ".build\windows\release-stage-$Architecture" }
if (-not $Compiler) { $Compiler = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe' }
if (-not (Test-Path -LiteralPath $Compiler)) { $Compiler = Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe' }
if (-not (Test-Path -LiteralPath $Compiler)) { throw 'Inno Setup 6 (ISCC.exe) was not found. Install JRSoftware.InnoSetup or run scripts/windows/bootstrap.ps1.' }
Import-Module (Join-Path $root 'apps\windows\Umbratic\Updater\update-core.psm1') -Force -DisableNameChecking
$version = (Get-Content (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version
$layout = Test-UpdateLayout $Stage $Architecture (Get-StableVersion $version)
Assert-DesktopLayout $layout
$output = Join-Path $root 'dist\packages'
New-Item -ItemType Directory -Path $output -Force | Out-Null
$images = Join-Path $root '.build\windows\setup-images'
& (Join-Path $PSScriptRoot 'setup-images.ps1') -Output $images
$arguments = @("/DAppVersion=$version", "/DArchitecture=$Architecture", "/DPackageDirectory=$($layout.Package)", "/DOutputDirectory=$output", "/DImageDirectory=$images")
if ($Sign) {
    # Inno Setup signs both Setup and the uninstaller it embeds; it replaces $q with a quote and $f with the quoted file.
    $arguments += '/DSign', "/Sumbratic=powershell.exe -NoProfile -ExecutionPolicy Bypass -File `$q$(Join-Path $PSScriptRoot 'sign.ps1')`$q -Path `$f"
}
& $Compiler @arguments (Join-Path $PSScriptRoot 'setup.iss')
if ($LASTEXITCODE -ne 0) { throw 'Windows Setup compilation failed.' }
$name = "Umbratic-windows-$Architecture-setup.exe"
if ($Sign -and (Get-AuthenticodeSignature -LiteralPath (Join-Path $output $name)).Status -ne 'Valid') { throw "$name is not validly signed." }
$hash = (Get-FileHash (Join-Path $output $name) -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText((Join-Path $output "$name.sha256"), "$hash  $name`n", [Text.Encoding]::ASCII)
Write-Host "Installer: $(Join-Path $output $name)"
