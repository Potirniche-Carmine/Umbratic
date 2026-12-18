# Checks a Windows release before it is published: both checksums match, Setup is signed, and the zip
# unpacks as the app's updater unpacks it, with every .dll and .exe validly signed and the app signed like Setup.
# -Unsigned checks an unsigned build the same way, without the signatures.
[CmdletBinding()]
param([Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Architecture, [switch]$Unsigned)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
Import-Module (Join-Path $root 'apps\windows\Umbratic\Updater\update-core.psm1') -Force -DisableNameChecking
$version = Get-StableVersion (Get-Content -Raw (Join-Path $root 'package.json') | ConvertFrom-Json).version
$output = Join-Path $root 'dist\packages'
$zipName = "Umbratic-windows-$Architecture.zip"
$setupName = "Umbratic-windows-$Architecture-setup.exe"
foreach ($name in @($zipName, $setupName)) {
    $file = Join-Path $output $name
    $expected = (Get-Content -Raw -LiteralPath "$file.sha256").Trim()
    $actual = "$((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant())  $name"
    if ($expected -cne $actual) { throw "$name does not match $name.sha256." }
}
function Get-Signer([string]$File) {
    $signature = Get-AuthenticodeSignature -LiteralPath $File
    if ($signature.Status -ne 'Valid' -or -not $signature.SignerCertificate) { throw "$File is not validly signed ($($signature.Status))." }
    return $signature.SignerCertificate.Subject
}
if (-not $Unsigned) {
    $signer = Get-Signer (Join-Path $output $setupName)
    if ($signer -match '(^|,\s*)O=Microsoft Corporation(,|$)') { throw "$setupName is signed by Microsoft, not by Umbratic's certificate." }
}
$check = Join-Path $root ".build\windows\verify-$Architecture"
if (Test-Path -LiteralPath $check) { Remove-Item -LiteralPath $check -Recurse -Force }
Expand-UpdateArchive (Join-Path $output $zipName) $check
$layout = Test-UpdateLayout $check $Architecture $version
Assert-DesktopLayout $layout
Write-Host "$zipName unpacks and checks as the app's updater checks it."
if ($Unsigned) { Remove-Item -LiteralPath $check -Recurse -Force; return }
$code = @(Get-ChildItem -LiteralPath $layout.Package -Recurse -File -Force | Where-Object { $_.Extension -in '.dll', '.exe' })
foreach ($file in $code) { $null = Get-Signer $file.FullName }
$native = [IO.Path]::GetDirectoryName($layout.Executable)
foreach ($file in @($layout.Executable, (Join-Path $native 'umbratic-engine.exe'))) {
    if ((Get-Signer $file) -cne $signer) { throw "$([IO.Path]::GetFileName($file)) is not signed with the same certificate as $setupName." }
}
Remove-Item -LiteralPath $check -Recurse -Force
Write-Host "Verified $zipName ($($code.Count) signed .dll and .exe files) and $setupName, signed by $signer."
