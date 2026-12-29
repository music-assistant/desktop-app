<#
.SYNOPSIS
    Builds and stages a single-architecture Music Assistant MSIX payload and .appxsym symbols.

.DESCRIPTION
    Compiles music-assistant-companion.exe with MUSIC_ASSISTANT_DISTRIBUTION=msix
    and release PDB debug symbols (stripping local paths), stages the executable,
    translation JSON files, and MSIX Assets PNGs into <OutputDir>/staging/<Arch>/,
    and packs the matching PDB into <OutputDir>/symbols/<IdentityName>_<Version>_<Arch>.appxsym.

.PARAMETER Arch
    Target Windows architecture: x64 or arm64.

.PARAMETER Version
    Package version (X.Y.Z or X.Y.Z.0). Defaults to src-tauri/tauri.conf.json
    (falling back to 0.0.1.0 when tauri.conf.json is 0.0.0).

.PARAMETER OutputDir
    Output root directory (default: packaging/msix/out).

.PARAMETER IdentityName
    Package Identity Name used for naming the .appxsym file.

.PARAMETER SkipBuild
    Skip cargo build and stage from the existing target/<rust-target>/release output.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('x64', 'arm64')]
    [string]$Arch,

    [string]$Version,

    [string]$OutputDir,

    [string]$IdentityName = $(if ($env:MSIX_PACKAGE_IDENTITY_NAME) { $env:MSIX_PACKAGE_IDENTITY_NAME } else { 'OpenHomeFoundation.MusicAssistant' }),

    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$tauriDir = Join-Path $repoRoot 'src-tauri'
$assetsDir = Join-Path $PSScriptRoot 'Assets'

if (-not $OutputDir) {
    $OutputDir = Join-Path $PSScriptRoot 'out'
}

function Resolve-MsixVersion {
    param([string]$InputVersion, [string]$TauriConfPath)

    $raw = $InputVersion
    if (-not $raw) {
        $conf = Get-Content -LiteralPath $TauriConfPath -Raw | ConvertFrom-Json
        $raw = [string]$conf.version
    }
    $raw = $raw.Trim().TrimStart('v')
    if ($raw -match '^(\d+)\.(\d+)\.(\d+)$') {
        $raw = "$($Matches[1]).$($Matches[2]).$($Matches[3]).0"
    }
    elseif ($raw -notmatch '^(\d+)\.(\d+)\.(\d+)\.(\d+)$') {
        throw "Invalid version '$raw'. Expected X.Y.Z or X.Y.Z.0."
    }

    $parts = $raw.Split('.') | ForEach-Object { [int]$_ }
    foreach ($part in $parts) {
        if ($part -lt 0 -or $part -gt 65535) {
            throw "Version component '$part' in '$raw' is outside MSIX uint16 range (0..65535)."
        }
    }
    if ($parts[3] -ne 0) {
        throw "MSIX Store version '$raw' must have 0 as the fourth component (X.Y.Z.0)."
    }
    if ($parts[0] -eq 0 -and $parts[1] -eq 0 -and $parts[2] -eq 0) {
        Write-Warning "Version 0.0.0.0 is invalid for MSIX packaging; substituting 0.0.1.0 for non-release build."
        return '0.0.1.0'
    }
    return $raw
}

$msixVersion = Resolve-MsixVersion -InputVersion $Version -TauriConfPath (Join-Path $tauriDir 'tauri.conf.json')
$rustTarget = if ($Arch -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }

# Ensure MSIX visual assets are valid before building/staging.
& (Join-Path $PSScriptRoot 'generate-assets.ps1') -Check

if (-not $SkipBuild) {
    $previousDistribution = $env:MUSIC_ASSISTANT_DISTRIBUTION
    $previousDebug = $env:CARGO_PROFILE_RELEASE_DEBUG
    $previousRustFlags = $env:RUSTFLAGS

    try {
        $env:MUSIC_ASSISTANT_DISTRIBUTION = 'msix'
        $env:CARGO_PROFILE_RELEASE_DEBUG = 'full'

        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
        $extraFlags = @(
            "--remap-path-prefix=$repoRoot=/src"
            "--remap-path-prefix=$cargoHome=/cargo"
            "--remap-path-prefix=$($env:USERPROFILE)=/user"
            '-C'
            'link-arg=/PDBALTPATH:%_PDB%'
        )
        $env:RUSTFLAGS = (($previousRustFlags, ($extraFlags -join ' ')) | Where-Object { $_ }) -join ' '

        Write-Host "Building Music Assistant ($Arch / $rustTarget) for MSIX v$msixVersion..."
        Push-Location $repoRoot
        try {
            $hasCargoTauri = $false
            & cargo tauri --version *> $null
            if ($LASTEXITCODE -eq 0) {
                $hasCargoTauri = $true
            }

            if ($hasCargoTauri) {
                & cargo tauri build --target $rustTarget --no-bundle
            }
            else {
                & cargo build --manifest-path (Join-Path $tauriDir 'Cargo.toml') --release --locked --target $rustTarget
            }
            if ($LASTEXITCODE -ne 0) {
                throw "Release build failed for $rustTarget with exit code $LASTEXITCODE."
            }
        }
        finally {
            Pop-Location
        }
    }
    finally {
        if ($null -eq $previousDistribution) { Remove-Item Env:\MUSIC_ASSISTANT_DISTRIBUTION -ErrorAction SilentlyContinue } else { $env:MUSIC_ASSISTANT_DISTRIBUTION = $previousDistribution }
        if ($null -eq $previousDebug) { Remove-Item Env:\CARGO_PROFILE_RELEASE_DEBUG -ErrorAction SilentlyContinue } else { $env:CARGO_PROFILE_RELEASE_DEBUG = $previousDebug }
        if ($null -eq $previousRustFlags) { Remove-Item Env:\RUSTFLAGS -ErrorAction SilentlyContinue } else { $env:RUSTFLAGS = $previousRustFlags }
    }
}

$releaseDir = Join-Path $tauriDir "target\$rustTarget\release"
$exeCandidates = @(
    (Join-Path $releaseDir 'music-assistant-companion.exe'),
    (Join-Path $releaseDir 'music-assistant.exe')
)
$exePath = $exeCandidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $exePath) {
    throw "Built executable not found in $releaseDir (checked music-assistant-companion.exe and music-assistant.exe)."
}

$pdbCandidates = @(
    (Join-Path $releaseDir 'music_assistant.pdb'),
    (Join-Path $releaseDir 'music_assistant_companion.pdb'),
    (Join-Path $releaseDir 'music-assistant-companion.pdb')
)
$pdbPath = $pdbCandidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $pdbPath) {
    throw "Matching PDB symbol file not found in $releaseDir. Ensure release debug info is enabled."
}

$stagingDir = Join-Path $OutputDir "staging\$Arch"
if (Test-Path -LiteralPath $stagingDir) {
    Remove-Item -LiteralPath $stagingDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null

# Stage binary
Copy-Item -LiteralPath $exePath -Destination (Join-Path $stagingDir 'music-assistant-companion.exe')

# Stage translation bundles at resources/translations/*.json (matches i18n.rs resource_dir layout)
$translationsSrc = Join-Path $tauriDir 'resources\translations'
$translationsDst = Join-Path $stagingDir 'resources\translations'
New-Item -ItemType Directory -Path $translationsDst -Force | Out-Null
Get-ChildItem -LiteralPath $translationsSrc -Filter '*.json' -File | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $translationsDst $_.Name)
}
if (-not (Test-Path -LiteralPath (Join-Path $translationsDst 'en.json'))) {
    throw "Expected translation file missing after staging: $translationsDst\en.json"
}

# Stage MSIX visual assets
$assetsDst = Join-Path $stagingDir 'Assets'
New-Item -ItemType Directory -Path $assetsDst -Force | Out-Null
Get-ChildItem -LiteralPath $assetsDir -Filter '*.png' -File | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $assetsDst $_.Name)
}

# Create .appxsym ZIP containing the matching PDB
$symbolsDir = Join-Path $OutputDir 'symbols'
New-Item -ItemType Directory -Path $symbolsDir -Force | Out-Null
$appxSymPath = Join-Path $symbolsDir "${IdentityName}_${msixVersion}_${Arch}.appxsym"
if (Test-Path -LiteralPath $appxSymPath) {
    Remove-Item -LiteralPath $appxSymPath -Force
}

$zip = [System.IO.Compression.ZipFile]::Open($appxSymPath, [System.IO.Compression.ZipArchiveMode]::Create)
try {
    $pdbEntryName = [System.IO.Path]::GetFileName($pdbPath)
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
        $zip,
        $pdbPath,
        $pdbEntryName,
        [System.IO.Compression.CompressionLevel]::Optimal
    ) | Out-Null
}
finally {
    $zip.Dispose()
}

Write-Host "Staged MSIX payload: $stagingDir"
Write-Host "Created symbol archive: $appxSymPath"
