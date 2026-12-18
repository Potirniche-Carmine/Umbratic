# Signing and zipping a release stage, shared by package.ps1 and sign-release.ps1.
function Get-UnsignedCode([string]$Package) {
    @(Get-ChildItem -LiteralPath $Package -Recurse -File -Force | Where-Object {
        $_.Extension -in '.dll', '.exe' -and (Get-AuthenticodeSignature -LiteralPath $_.FullName).Status -ne 'Valid'
    } | ForEach-Object FullName)
}
function Invoke-StageSigning([string]$Stage) {
    $package = Join-Path $Stage 'Package'
    # Microsoft's runtime files keep their own signatures; only unsigned code is signed.
    $unsigned = @(Get-UnsignedCode $package)
    if ($unsigned.Count) { & (Join-Path $PSScriptRoot 'sign.ps1') -Path $unsigned }
    else { Write-Host 'Every native file is already signed.' }
    $left = @(Get-UnsignedCode $package)
    if ($left.Count) { throw "These files are still not validly signed:`n$($left -join "`n")" }
}
function New-ReleaseArchive([string]$Stage, [string]$Architecture, [string]$Output) {
    New-Item -ItemType Directory -Path $Output -Force | Out-Null
    $zip = Join-Path $Output "Umbratic-windows-$Architecture.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    # ZIP supports timestamps 1980 through 2107; clamp staged copies so Compress-Archive never rejects epoch files.
    $zipMinimum = [datetime]::new(1980, 1, 2)
    $zipMaximum = [datetime]::new(2107, 12, 30)
    Get-ChildItem $Stage -Recurse -Force | ForEach-Object {
        if ($_.LastWriteTime -lt $zipMinimum) { $_.LastWriteTime = $zipMinimum }
        elseif ($_.LastWriteTime -gt $zipMaximum) { $_.LastWriteTime = $zipMaximum }
    }
    Compress-Archive -Path (Join-Path $Stage '*') -DestinationPath $zip -CompressionLevel Optimal
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$zip.sha256", "$hash  Umbratic-windows-$Architecture.zip`n", [Text.Encoding]::ASCII)
    return $zip
}
