# Add app-local runtime files without changing the registered package layout.
function Initialize-DesktopLayout([string]$Stage, [string]$Architecture, [string]$MakePri) {
    $package = Join-Path $Stage 'Package'
    [xml]$manifest = Get-Content -LiteralPath (Join-Path $package 'AppxManifest.xml') -Raw
    $native = Split-Path (Resolve-LayoutPath $package $manifest.Package.Applications.Application.Executable) -Parent
    $work = Join-Path (Split-Path $Stage -Parent) ('desktop-resources-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        $frameworkPri = Join-Path $native 'WinUI.framework.pri'
        foreach ($dependency in Get-ChildItem (Join-Path $Stage "Dependencies\$Architecture") -File) {
            $zip = [IO.Compression.ZipFile]::OpenRead($dependency.FullName)
            try {
                foreach ($entry in $zip.Entries) {
                    if ($entry.FullName -match '^[^/\\]+\.dll$') {
                        $target = Join-Path $native $entry.Name
                        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $true)
                        Assert-PeArchitecture $target $Architecture
                    } elseif ($dependency.Name -like 'Microsoft.UI.Xaml*' -and $entry.FullName -ceq 'resources.pri') {
                        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $frameworkPri, $true)
                    }
                }
            } finally { $zip.Dispose() }
        }
        if (-not (Test-Path -LiteralPath $frameworkPri)) { throw 'The WinUI framework resource index is missing.' }
        $config = Join-Path $work 'priconfig.xml'
        & $MakePri createconfig /cf $config /dq en-US /o | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Could not create the desktop resource configuration.' }
        [xml]$settings = Get-Content -LiteralPath $config -Raw
        $null = $settings.resources.RemoveChild($settings.resources.packaging)
        $settings.Save($config)
        $merged = Join-Path $work 'resources.pri'
        $shim = Join-Path $native 'Microsoft.UI.Xaml.pri'
        $savedShim = Join-Path $work 'Microsoft.UI.Xaml.pri'
        Move-Item -LiteralPath $shim -Destination $savedShim
        try {
            & $MakePri new /pr $native /cf $config /of $merged /in Application /o | Out-Null
            if ($LASTEXITCODE -ne 0) { throw 'Could not merge the desktop resource indexes.' }
        } finally { Move-Item -LiteralPath $savedShim -Destination $shim }
        Copy-Item -LiteralPath $merged -Destination (Join-Path $native 'resources.pri')
        Remove-Item -LiteralPath $frameworkPri
        [IO.File]::WriteAllText((Join-Path $package 'umbratic-desktop.txt'), '1', [Text.Encoding]::ASCII)
    } finally {
        if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
    }
}
