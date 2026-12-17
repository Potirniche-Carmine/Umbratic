[CmdletBinding()]
param(
    [switch]$Build,
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release',
    [ValidateSet('x64', 'arm64')][string]$Architecture
)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$exe = Join-Path $root 'build\current\Umbratic.exe'
if ($Build -or -not (Test-Path -LiteralPath $exe)) {
    $args = @('-Configuration', $Configuration)
    if ($Architecture) { $args += @('-Architecture', $Architecture) }
    & (Join-Path $PSScriptRoot 'build.ps1') @args
}
$devHome = if ($env:UMBRATIC_HOME) { [IO.Path]::GetFullPath($env:UMBRATIC_HOME) } else { Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'Umbratic-Dev' }
New-Item -ItemType Directory -Path $devHome -Force | Out-Null
$env:UMBRATIC_HOME = $devHome
& $exe
