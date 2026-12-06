[CmdletBinding()]
param(
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release',
    [switch]$SkipNpmInstall,
    [switch]$SkipTests,
    [ValidateSet('x64', 'arm64')][string]$Architecture
)
$ErrorActionPreference = 'Stop'
if (-not $Architecture) {
    $osArch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
    $Architecture = if ($osArch -eq 'arm64') { 'arm64' } else { 'x64' }
}
$nativePlatform = if ($Architecture -eq 'arm64') { 'ARM64' } else { 'x64' }
$rustTarget = if ($Architecture -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { throw 'Visual Studio build tools are missing. Run scripts/windows/bootstrap.ps1.' }
$vsInstalls = @(& $vswhere -all -sort -products '*' -version '[17.0,18.0)' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
if (-not $vsInstalls) { throw 'Visual Studio 2022 with C++ tools is required. Run scripts/windows/bootstrap.ps1.' }
# The MSIX packaging project needs the DesktopBridge targets.
$vs = $vsInstalls | Where-Object { Test-Path (Join-Path $_ 'MSBuild\Microsoft\DesktopBridge\Microsoft.DesktopBridge.props') } | Select-Object -First 1
if (-not $vs) { throw 'No Visual Studio 2022 install has the Windows app packaging tools (MSBuild\Microsoft\DesktopBridge). Run scripts/windows/bootstrap.ps1.' }
function Find-Command([string]$Name) {
    $cmd = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $cmd) { throw "Required tool '$Name' was not found on PATH." }
    return $cmd.Source
}
$node = Find-Command 'node'
$npm = Find-Command 'npm'
$npx = Find-Command 'npx'
$cargo = Find-Command 'cargo'
$rustup = Find-Command 'rustup'

$devcmd = Join-Path $vs 'Common7\Tools\VsDevCmd.bat'
& cmd.exe /d /s /c "call `"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && set" | ForEach-Object {
    if ($_ -match '^([^=]+)=(.*)$') { [Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process') }
}
if ($LASTEXITCODE -ne 0) { throw 'Could not initialize the Visual Studio environment.' }
function Run([string]$Exe, [string[]]$Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Exe failed with exit code $LASTEXITCODE." }
}
New-Item -ItemType Directory -Path (Join-Path $root 'build\windows') -Force | Out-Null
Push-Location $root
try {
    Run $node @('scripts/ci/check-version.mjs')
    if (-not $SkipNpmInstall) { Run $npm @('ci', '--no-audit', '--no-fund') }
    Run $rustup @('target', 'add', $rustTarget)
    # The offline notice collector needs all target dependency metadata.
    Run $cargo @('fetch', '--locked', '--target', $rustTarget)
    if (-not $SkipTests) {
        Run $cargo @('test', '--workspace', '--locked')
        Run $npm @('run', 'typecheck')
        Run $npm @('run', 'test:ui')
        Run $npm @('run', 'test:native')
    }
    Run $cargo @('build', '--locked', '--release', '--target', $rustTarget, '-p', 'umbratic-engine')
    $engineBinary = Join-Path $root "target\$rustTarget\release\umbratic-engine.exe"
    if (-not (Test-Path -LiteralPath $engineBinary)) { throw "Built engine binary not found at $engineBinary." }
    Copy-Item -LiteralPath $engineBinary -Destination (Join-Path $root 'apps\windows\Umbratic\umbratic-engine.exe') -Force

    $bundle = Join-Path $root 'apps\windows\Umbratic\Bundle'
    if (Test-Path -LiteralPath $bundle) { Remove-Item -LiteralPath $bundle -Recurse -Force }
    New-Item -ItemType Directory -Path $bundle -Force | Out-Null
    Run $npx @('--no-install', 'react-native', 'bundle', '--entry-file', 'index.js', '--platform', 'windows', '--dev', 'false', '--minify', 'true', '--bundle-output', (Join-Path $bundle 'index.windows.bundle'), '--assets-dest', $bundle)
    Run $npx @('--no-install', '@react-native-community/cli', 'autolink-windows', '--sln', 'apps\windows\Umbratic.sln', '--proj', 'apps\windows\Umbratic\Umbratic.vcxproj')
    $msbuild = Join-Path $vs 'MSBuild\Current\Bin\MSBuild.exe'
    $packages = Join-Path $root "build\windows\packages\$Architecture\"
    Run $msbuild @('apps\windows\Umbratic.sln', '/restore', '/m', "/p:Configuration=$Configuration", "/p:Platform=$nativePlatform", '/p:AppxBundle=Never', "/p:AppxBundlePlatforms=$nativePlatform", '/p:AppxPackageSigningEnabled=false', '/p:GenerateAppxPackageOnBuild=true', '/p:UapAppxPackageBuildMode=SideloadOnly', "/p:AppxPackageDir=$packages", '/verbosity:minimal', "/bl:build\windows\build-$Architecture-$Configuration.binlog")
    Write-Host "Windows build complete: $packages"
} finally { Pop-Location }
