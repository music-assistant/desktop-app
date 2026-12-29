<#
.SYNOPSIS
    Generates or verifies the MSIX visual assets from app-icon.png.

.DESCRIPTION
    Renders all required MSIX scale and targetsize PNG icons into
    packaging/msix/Assets/ using Windows System.Drawing. Keeps unsuffixed base
    filenames as scale-100 to avoid duplicate MakePri scale-100 candidates.

.PARAMETER SourceIcon
    Path to the master square PNG icon (default: <repo>/app-icon.png).

.PARAMETER OutputDir
    Directory where MSIX Assets PNGs are written (default: packaging/msix/Assets).

.PARAMETER Check
    Verify that every expected asset exists with exact pixel dimensions without
    regenerating files.
#>
[CmdletBinding()]
param(
    [string]$SourceIcon,
    [string]$OutputDir,
    [switch]$Check
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $SourceIcon) {
    $SourceIcon = Join-Path $repoRoot 'app-icon.png'
}
if (-not $OutputDir) {
    $OutputDir = Join-Path $PSScriptRoot 'Assets'
}

# Unsuffixed base PNGs act as scale-100 (never emit both Foo.png and Foo.scale-100.png).
$assetSpecs = @(
    @{ Name = 'StoreLogo.png'; Width = 50; Height = 50; Mode = 'Square' }
    @{ Name = 'StoreLogo.scale-125.png'; Width = 63; Height = 63; Mode = 'Square' }
    @{ Name = 'StoreLogo.scale-150.png'; Width = 75; Height = 75; Mode = 'Square' }
    @{ Name = 'StoreLogo.scale-200.png'; Width = 100; Height = 100; Mode = 'Square' }
    @{ Name = 'StoreLogo.scale-400.png'; Width = 200; Height = 200; Mode = 'Square' }

    @{ Name = 'Square44x44Logo.png'; Width = 44; Height = 44; Mode = 'Square' }
    @{ Name = 'Square44x44Logo.scale-125.png'; Width = 55; Height = 55; Mode = 'Square' }
    @{ Name = 'Square44x44Logo.scale-150.png'; Width = 66; Height = 66; Mode = 'Square' }
    @{ Name = 'Square44x44Logo.scale-200.png'; Width = 88; Height = 88; Mode = 'Square' }
    @{ Name = 'Square44x44Logo.scale-400.png'; Width = 176; Height = 176; Mode = 'Square' }

    @{ Name = 'Square150x150Logo.png'; Width = 150; Height = 150; Mode = 'Square' }
    @{ Name = 'Square150x150Logo.scale-125.png'; Width = 188; Height = 188; Mode = 'Square' }
    @{ Name = 'Square150x150Logo.scale-150.png'; Width = 225; Height = 225; Mode = 'Square' }
    @{ Name = 'Square150x150Logo.scale-200.png'; Width = 300; Height = 300; Mode = 'Square' }
    @{ Name = 'Square150x150Logo.scale-400.png'; Width = 600; Height = 600; Mode = 'Square' }

    @{ Name = 'Wide310x150Logo.png'; Width = 310; Height = 150; Mode = 'Wide' }
    @{ Name = 'Wide310x150Logo.scale-125.png'; Width = 388; Height = 188; Mode = 'Wide' }
    @{ Name = 'Wide310x150Logo.scale-150.png'; Width = 465; Height = 225; Mode = 'Wide' }
    @{ Name = 'Wide310x150Logo.scale-200.png'; Width = 620; Height = 300; Mode = 'Wide' }
    @{ Name = 'Wide310x150Logo.scale-400.png'; Width = 1240; Height = 600; Mode = 'Wide' }
)

foreach ($size in @(16, 24, 32, 48, 256)) {
    $assetSpecs += @{ Name = "Square44x44Logo.targetsize-$size.png"; Width = $size; Height = $size; Mode = 'Square' }
    $assetSpecs += @{ Name = "Square44x44Logo.targetsize-${size}_altform-unplated.png"; Width = $size; Height = $size; Mode = 'Square' }
    $assetSpecs += @{ Name = "Square44x44Logo.targetsize-${size}_altform-lightunplated.png"; Width = $size; Height = $size; Mode = 'Square' }
}

function Get-PngDimensions {
    param([Parameter(Mandatory)][string]$Path)

    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $header = New-Object byte[] 24
        $read = $stream.Read($header, 0, 24)
        if ($read -lt 24) {
            throw "File is too small to be a valid PNG: $Path"
        }
        $sig = @(0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
        for ($i = 0; $i -lt 8; $i++) {
            if ($header[$i] -ne $sig[$i]) {
                throw "Invalid PNG signature: $Path"
            }
        }
        $width = ([int]$header[16] -shl 24) -bor ([int]$header[17] -shl 16) -bor ([int]$header[18] -shl 8) -bor [int]$header[19]
        $height = ([int]$header[20] -shl 24) -bor ([int]$header[21] -shl 16) -bor ([int]$header[22] -shl 8) -bor [int]$header[23]
        return @{ Width = $width; Height = $height }
    }
    finally {
        $stream.Dispose()
    }
}

if ($Check) {
    $errors = New-Object System.Collections.Generic.List[string]
    foreach ($spec in $assetSpecs) {
        $assetPath = Join-Path $OutputDir $spec.Name
        if (-not (Test-Path -LiteralPath $assetPath)) {
            $errors.Add("Missing asset: $($spec.Name)")
            continue
        }
        try {
            $dims = Get-PngDimensions -Path $assetPath
            if ($dims.Width -ne $spec.Width -or $dims.Height -ne $spec.Height) {
                $errors.Add("Dimension mismatch for $($spec.Name): expected $($spec.Width)x$($spec.Height), got $($dims.Width)x$($dims.Height)")
            }
        }
        catch {
            $errors.Add($_.Exception.Message)
        }
    }

    foreach ($forbidden in @('StoreLogo.scale-100.png', 'Square44x44Logo.scale-100.png', 'Square150x150Logo.scale-100.png', 'Wide310x150Logo.scale-100.png')) {
        if (Test-Path -LiteralPath (Join-Path $OutputDir $forbidden)) {
            $errors.Add("Duplicate scale-100 candidate must not exist: $forbidden")
        }
    }

    if ($errors.Count -gt 0) {
        foreach ($err in $errors) {
            Write-Error $err
        }
        throw "MSIX asset check failed with $($errors.Count) error(s)."
    }

    Write-Host "Verified $($assetSpecs.Count) MSIX icon assets in $OutputDir."
    exit 0
}

if (-not (Test-Path -LiteralPath $SourceIcon)) {
    throw "Source icon not found: $SourceIcon"
}

# Delegate GDI+ System.Drawing rendering to Windows PowerShell 5.1 when invoked from PowerShell 7+.
if ($PSVersionTable.PSEdition -ne 'Desktop') {
    $winPs = Get-Command 'powershell.exe' -ErrorAction SilentlyContinue
    if (-not $winPs) {
        throw 'Windows PowerShell 5.1 (powershell.exe) is required to render MSIX assets with System.Drawing.'
    }
    & $winPs.Source -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $PSCommandPath -SourceIcon $SourceIcon -OutputDir $OutputDir
    if ($LASTEXITCODE -ne 0) {
        throw "Asset generation failed with exit code $LASTEXITCODE."
    }
    exit 0
}

Add-Type -AssemblyName System.Drawing

if (-not (Test-Path -LiteralPath $OutputDir)) {
    New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
}

$sourceImage = [System.Drawing.Image]::FromFile((Resolve-Path -LiteralPath $SourceIcon).Path)
try {
    foreach ($spec in $assetSpecs) {
        $width = [int]$spec.Width
        $height = [int]$spec.Height
        $destPath = Join-Path $OutputDir $spec.Name

        $bitmap = New-Object System.Drawing.Bitmap($width, $height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        try {
            $bitmap.SetResolution(96, 96)
            $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
            try {
                $graphics.Clear([System.Drawing.Color]::Transparent)
                $graphics.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceCopy
                $graphics.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
                $graphics.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $graphics.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
                $graphics.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality

                $attrs = New-Object System.Drawing.Imaging.ImageAttributes
                try {
                    $attrs.SetWrapMode([System.Drawing.Drawing2D.WrapMode]::TileFlipXY)
                    if ($spec.Mode -eq 'Wide') {
                        $iconSize = [int][Math]::Round($height * 0.72)
                        $offsetX = [int][Math]::Floor(($width - $iconSize) / 2.0)
                        $offsetY = [int][Math]::Floor(($height - $iconSize) / 2.0)
                        $destRect = New-Object System.Drawing.Rectangle($offsetX, $offsetY, $iconSize, $iconSize)
                    }
                    else {
                        $destRect = New-Object System.Drawing.Rectangle(0, 0, $width, $height)
                    }

                    $graphics.DrawImage(
                        $sourceImage,
                        $destRect,
                        0,
                        0,
                        $sourceImage.Width,
                        $sourceImage.Height,
                        [System.Drawing.GraphicsUnit]::Pixel,
                        $attrs
                    )
                }
                finally {
                    $attrs.Dispose()
                }
            }
            finally {
                $graphics.Dispose()
            }

            $bitmap.Save($destPath, [System.Drawing.Imaging.ImageFormat]::Png)
        }
        finally {
            $bitmap.Dispose()
        }
    }
}
finally {
    $sourceImage.Dispose()
}

Write-Host "Generated $($assetSpecs.Count) MSIX icon assets in $OutputDir."
