# Draws the Inno Setup wizard images from Umbratic's app icon: a dark monochrome side panel
# for the first and last pages, and the app tile for the page headers.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Output)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$iconPath = Join-Path $root 'macos\Umbratic-macOS\Assets.xcassets\AppIcon.appiconset\icon-1024.png'
if (-not (Test-Path -LiteralPath $iconPath)) { throw "App icon not found at $iconPath." }
$source = [Drawing.Bitmap]::FromFile($iconPath)
try {
    function Save-Image([string]$Name, [int]$Width, [int]$Height, [scriptblock]$Draw) {
        $bitmap = [Drawing.Bitmap]::new($Width, $Height, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $graphics.SmoothingMode = [Drawing.Drawing2D.SmoothingMode]::AntiAlias
            $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $graphics.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::HighQuality
            & $Draw $graphics $Width $Height
            $bitmap.Save((Join-Path $Output $Name), [Drawing.Imaging.ImageFormat]::Png)
        } finally { $graphics.Dispose(); $bitmap.Dispose() }
    }
    New-Item -ItemType Directory -Path $Output -Force | Out-Null
    foreach ($scale in 100, 150, 200) {
        Save-Image "panel-$scale.png" (164 * $scale / 100) (314 * $scale / 100) {
            param($graphics, $width, $height)
            $area = [Drawing.Rectangle]::new(0, 0, $width, $height)
            $gradient = [Drawing.Drawing2D.LinearGradientBrush]::new($area, [Drawing.ColorTranslator]::FromHtml('#232326'), [Drawing.ColorTranslator]::FromHtml('#141416'), 90)
            try { $graphics.FillRectangle($gradient, $area) } finally { $gradient.Dispose() }
            $size = [int]($width * 0.56)
            $x = [int](($width - $size) / 2)
            $y = [int](($height - $size) / 2)
            $graphics.DrawImage($source, [Drawing.Rectangle]::new($x, $y, $size, $size))
        }
        Save-Image "tile-$scale.png" (55 * $scale / 100) (55 * $scale / 100) {
            param($graphics, $width, $height)
            $graphics.Clear([Drawing.Color]::Transparent)
            $inset = [int]([Math]::Max(1, $width * 0.04))
            $size = $width - (2 * $inset)
            $graphics.DrawImage($source, [Drawing.Rectangle]::new($inset, $inset, $size, $size))
        }
    }
} finally {
    $source.Dispose()
}
