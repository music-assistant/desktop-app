<#
.SYNOPSIS
    Packages staged architecture folders into a Store-submittable .msixbundle and .msixupload.

.DESCRIPTION
    Renders packaging/msix/Package.appxmanifest with Partner Center identity values
    (or placeholder defaults), invokes `winapp package` to produce an unsigned
    .msix (single arch) or .msixbundle (multi-arch), wraps the bundle and matching
    .appxsym symbol archives into a .msixupload archive, and verifies the resulting
    package contents and manifest invariants.

.PARAMETER StagingDirs
    One or more staged per-architecture payload directories produced by stage-msix.ps1.

.PARAMETER SymbolFiles
    Optional paths to .appxsym files matching each staged architecture. When two or
    more staging directories are supplied, SymbolFiles must match StagingDirs so a
    complete .msixupload (1 .msixbundle + N .appxsym) can be created.

.PARAMETER Version
    Package version (X.Y.Z or X.Y.Z.0). Defaults to src-tauri/tauri.conf.json
    (falling back to 0.0.1.0 when tauri.conf.json is 0.0.0).

.PARAMETER OutputDir
    Output directory for the generated .msixbundle / .msixupload (default: packaging/msix/out).

.PARAMETER ManifestTemplate
    Path to the manifest template (default: packaging/msix/Package.appxmanifest).

.PARAMETER IdentityName
    Partner Center Package Identity Name (env: MSIX_PACKAGE_IDENTITY_NAME).

.PARAMETER Publisher
    Partner Center Publisher DN, e.g. CN=XXXXXXXX-... (env: MSIX_PACKAGE_PUBLISHER).

.PARAMETER PublisherDisplayName
    Partner Center Publisher Display Name (env: MSIX_PUBLISHER_DISPLAY_NAME).

.PARAMETER DisplayName
    App Display Name (env: MSIX_DISPLAY_NAME).

.PARAMETER PhoneProductId
    Partner Center PhoneProductId GUID (env: MSIX_PHONE_PRODUCT_ID).

.PARAMETER PhonePublisherId
    Partner Center PhonePublisherId GUID (env: MSIX_PHONE_PUBLISHER_ID).

.PARAMETER RequireStoreIdentity
    Fail if placeholder identity values are still in use.

.PARAMETER SkipVerify
    Skip post-packaging verification of the archive and manifest.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string[]]$StagingDirs,

    [string[]]$SymbolFiles = @(),

    [string]$Version,

    [string]$OutputDir,

    [string]$ManifestTemplate,

    [string]$IdentityName = $(if ($env:MSIX_PACKAGE_IDENTITY_NAME) { $env:MSIX_PACKAGE_IDENTITY_NAME } else { 'OpenHomeFoundation.MusicAssistant' }),

    [string]$Publisher = $(if ($env:MSIX_PACKAGE_PUBLISHER) { $env:MSIX_PACKAGE_PUBLISHER } else { 'CN=00000000-0000-0000-0000-000000000000' }),

    [string]$PublisherDisplayName = $(if ($env:MSIX_PUBLISHER_DISPLAY_NAME) { $env:MSIX_PUBLISHER_DISPLAY_NAME } else { 'Open Home Foundation' }),

    [string]$DisplayName = $(if ($env:MSIX_DISPLAY_NAME) { $env:MSIX_DISPLAY_NAME } else { 'Music Assistant' }),

    [string]$PhoneProductId = $(if ($env:MSIX_PHONE_PRODUCT_ID) { $env:MSIX_PHONE_PRODUCT_ID } else { '00000000-0000-0000-0000-000000000000' }),

    [string]$PhonePublisherId = $(if ($env:MSIX_PHONE_PUBLISHER_ID) { $env:MSIX_PHONE_PUBLISHER_ID } else { '00000000-0000-0000-0000-000000000000' }),

    [switch]$RequireStoreIdentity,

    [switch]$SkipVerify
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$tauriConfPath = Join-Path $repoRoot 'src-tauri\tauri.conf.json'

if (-not $OutputDir) {
    $OutputDir = Join-Path $PSScriptRoot 'out'
}
if (-not $ManifestTemplate) {
    $ManifestTemplate = Join-Path $PSScriptRoot 'Package.appxmanifest'
}
if (-not (Test-Path -LiteralPath $ManifestTemplate)) {
    throw "Manifest template not found: $ManifestTemplate"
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

function Test-GuidFormat {
    param([string]$Value, [string]$FieldName)
    $parsed = [Guid]::Empty
    if (-not [Guid]::TryParse($Value, [ref]$parsed)) {
        throw "$FieldName must be a valid GUID, got '$Value'."
    }
}

$msixVersion = Resolve-MsixVersion -InputVersion $Version -TauriConfPath $tauriConfPath

if ($Publisher -match 'OID\.2\.25\.311729368913984317654407730594956997722') {
    throw "Publisher must never include the unsigned OID: $Publisher"
}
if ($Publisher -notmatch '^CN=.+') {
    throw "Publisher must be a valid X.500 DN starting with CN=, got '$Publisher'."
}
Test-GuidFormat -Value $PhoneProductId -FieldName 'PhoneProductId'
Test-GuidFormat -Value $PhonePublisherId -FieldName 'PhonePublisherId'

$zeroGuid = '00000000-0000-0000-0000-000000000000'
$hasPlaceholderIdentity = ($Publisher -like "*$zeroGuid*") -or ($PhoneProductId -eq $zeroGuid) -or ($PhonePublisherId -eq $zeroGuid)
if ($hasPlaceholderIdentity) {
    $msg = 'Using placeholder Partner Center identity values. Override via MSIX_* environment variables or script parameters before submitting to Microsoft Store.'
    if ($RequireStoreIdentity) {
        throw $msg
    }
    Write-Warning $msg
}

function Get-PeArchitecture {
    param([Parameter(Mandatory)][string]$ExePath)

    $stream = [System.IO.File]::OpenRead($ExePath)
    try {
        $reader = New-Object System.IO.BinaryReader($stream)
        try {
            if ($reader.ReadUInt16() -ne 0x5A4D) {
                throw "File is not a valid PE executable (missing MZ header): $ExePath"
            }
            $stream.Seek(0x3C, [System.IO.SeekOrigin]::Begin) | Out-Null
            $peOffset = $reader.ReadInt32()
            $stream.Seek($peOffset, [System.IO.SeekOrigin]::Begin) | Out-Null
            if ($reader.ReadUInt32() -ne 0x00004550) {
                throw "File is not a valid PE executable (missing PE signature): $ExePath"
            }
            $machine = $reader.ReadUInt16()
            switch ($machine) {
                0x8664 { return 'x64' }
                0xAA64 { return 'arm64' }
                0x014C { return 'x86' }
                default { throw ("Unsupported PE machine type 0x{0:X4} in {1}" -f $machine, $ExePath) }
            }
        }
        finally {
            $reader.Dispose()
        }
    }
    finally {
        $stream.Dispose()
    }
}

$resolvedStagingDirs = @()
$detectedArches = @()
foreach ($dir in $StagingDirs) {
    $resolved = (Resolve-Path -LiteralPath $dir).Path
    foreach ($requiredFile in @('music-assistant-companion.exe', 'resources\translations\en.json', 'Assets\StoreLogo.png')) {
        if (-not (Test-Path -LiteralPath (Join-Path $resolved $requiredFile))) {
            throw "Staged directory '$resolved' is missing required file '$requiredFile'."
        }
    }
    $detectedArches += Get-PeArchitecture -ExePath (Join-Path $resolved 'music-assistant-companion.exe')
    $resolvedStagingDirs += $resolved
}

if (@($detectedArches | Select-Object -Unique).Count -ne $detectedArches.Count) {
    throw "Duplicate architecture detected across StagingDirs: $($detectedArches -join ', ')"
}

$resolvedSymbolFiles = @()
foreach ($sym in $SymbolFiles) {
    $resolvedSymbolFiles += (Resolve-Path -LiteralPath $sym).Path
}

if ($resolvedStagingDirs.Count -ge 2 -and $resolvedSymbolFiles.Count -gt 0 -and $resolvedSymbolFiles.Count -ne $resolvedStagingDirs.Count) {
    throw "Expected $($resolvedStagingDirs.Count) .appxsym file(s) to match staging directories, got $($resolvedSymbolFiles.Count)."
}

$winappCmd = Get-Command 'winapp' -ErrorAction SilentlyContinue
if (-not $winappCmd) {
    throw 'winapp CLI was not found on PATH. Install via `winget install Microsoft.winappcli --source winget` or `microsoft/setup-WinAppCli`.'
}

New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("ma-msix-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tempDir -Force | Out-Null

try {
    $isBundle = $resolvedStagingDirs.Count -ge 2
    $manifestArch = if ($isBundle) { 'neutral' } else { $detectedArches[0] }

    $renderedManifestPath = Join-Path $tempDir 'Package.appxmanifest'
    $templateContent = Get-Content -LiteralPath $ManifestTemplate -Raw
    $replacements = @{
        '__PACKAGE_IDENTITY_NAME__'  = [System.Security.SecurityElement]::Escape($IdentityName)
        '__PACKAGE_PUBLISHER__'      = [System.Security.SecurityElement]::Escape($Publisher)
        '__PACKAGE_VERSION__'        = [System.Security.SecurityElement]::Escape($msixVersion)
        '__PROCESSOR_ARCHITECTURE__' = [System.Security.SecurityElement]::Escape($manifestArch)
        '__PHONE_PRODUCT_ID__'       = [System.Security.SecurityElement]::Escape($PhoneProductId)
        '__PHONE_PUBLISHER_ID__'     = [System.Security.SecurityElement]::Escape($PhonePublisherId)
        '__DISPLAY_NAME__'           = [System.Security.SecurityElement]::Escape($DisplayName)
        '__PUBLISHER_DISPLAY_NAME__' = [System.Security.SecurityElement]::Escape($PublisherDisplayName)
    }
    foreach ($token in $replacements.Keys) {
        $templateContent = $templateContent.Replace($token, $replacements[$token])
    }
    if ($templateContent -match '__[A-Z0-9_]+__') {
        throw "Unreplaced template token remained in rendered manifest: $($Matches[0])"
    }

    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($renderedManifestPath, $templateContent, $utf8NoBom)

    $packageExt = if ($isBundle) { '.msixbundle' } else { '.msix' }
    $packageSuffix = if ($isBundle) { ($detectedArches | Sort-Object) -join '_' } else { $detectedArches[0] }
    $packagePath = Join-Path $OutputDir "${IdentityName}_${msixVersion}_${packageSuffix}${packageExt}"
    if (Test-Path -LiteralPath $packagePath) {
        Remove-Item -LiteralPath $packagePath -Force
    }

    $winappArgs = @('package') + $resolvedStagingDirs + @(
        '--manifest', $renderedManifestPath,
        '--version', $msixVersion,
        '--output', $packagePath,
        '--quiet'
    )

    Write-Host "Running winapp $($winappArgs -join ' ')"
    & $winappCmd.Source @winappArgs
    if ($LASTEXITCODE -ne 0) {
        throw "winapp package failed with exit code $LASTEXITCODE."
    }
    if (-not (Test-Path -LiteralPath $packagePath)) {
        throw "Expected output package was not created: $packagePath"
    }

    $uploadPath = $null
    if ($resolvedSymbolFiles.Count -gt 0) {
        $uploadPath = Join-Path $OutputDir "${IdentityName}_${msixVersion}_${packageSuffix}.msixupload"
        if (Test-Path -LiteralPath $uploadPath) {
            Remove-Item -LiteralPath $uploadPath -Force
        }

        $uploadZip = [System.IO.Compression.ZipFile]::Open($uploadPath, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $uploadZip,
                $packagePath,
                [System.IO.Path]::GetFileName($packagePath),
                [System.IO.Compression.CompressionLevel]::NoCompression
            ) | Out-Null

            foreach ($symFile in $resolvedSymbolFiles) {
                [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                    $uploadZip,
                    $symFile,
                    [System.IO.Path]::GetFileName($symFile),
                    [System.IO.Compression.CompressionLevel]::NoCompression
                ) | Out-Null
            }
        }
        finally {
            $uploadZip.Dispose()
        }
    }

    if (-not $SkipVerify) {
        function Test-MsixSlice {
            param([string]$MsixFile, [string]$ExpectedName, [string]$ExpectedPublisher, [string]$ExpectedVersion)

            $sliceZip = [System.IO.Compression.ZipFile]::OpenRead($MsixFile)
            try {
                $entryNames = @($sliceZip.Entries | ForEach-Object { $_.FullName.Replace('\', '/') })
                foreach ($requiredEntry in @('AppxManifest.xml', 'resources.pri', 'music-assistant-companion.exe', 'resources/translations/en.json', 'Assets/StoreLogo.png')) {
                    if ($entryNames -notcontains $requiredEntry) {
                        throw "MSIX slice '$(Split-Path -Leaf $MsixFile)' is missing entry '$requiredEntry'."
                    }
                }

                $manifestEntry = $sliceZip.GetEntry('AppxManifest.xml')
                $reader = New-Object System.IO.StreamReader($manifestEntry.Open())
                try {
                    [xml]$xml = $reader.ReadToEnd()
                }
                finally {
                    $reader.Dispose()
                }

                $ns = New-Object System.Xml.XmlNamespaceManager($xml.NameTable)
                $ns.AddNamespace('m', 'http://schemas.microsoft.com/appx/manifest/foundation/windows10')
                $ns.AddNamespace('desktop', 'http://schemas.microsoft.com/appx/manifest/desktop/windows10')
                $ns.AddNamespace('uap17', 'http://schemas.microsoft.com/appx/manifest/uap/windows10/17')

                $identity = $xml.SelectSingleNode('/m:Package/m:Identity', $ns)
                if ($identity.Name -ne $ExpectedName) {
                    throw "Manifest Identity Name mismatch: expected '$ExpectedName', got '$($identity.Name)'."
                }
                if ($identity.Publisher -ne $ExpectedPublisher) {
                    throw "Manifest Identity Publisher mismatch: expected '$ExpectedPublisher', got '$($identity.Publisher)'."
                }
                if ($identity.Version -ne $ExpectedVersion) {
                    throw "Manifest Identity Version mismatch: expected '$ExpectedVersion', got '$($identity.Version)'."
                }
                if ($identity.ProcessorArchitecture -notin @('x64', 'arm64')) {
                    throw "Unexpected ProcessorArchitecture '$($identity.ProcessorArchitecture)' in '$(Split-Path -Leaf $MsixFile)'."
                }

                $updateWhileInUse = $xml.SelectSingleNode('/m:Package/m:Properties/uap17:UpdateWhileInUse', $ns)
                if (-not $updateWhileInUse -or $updateWhileInUse.InnerText -ne 'defer') {
                    throw "Manifest is missing <uap17:UpdateWhileInUse>defer</uap17:UpdateWhileInUse>."
                }

                $vcLibs = $xml.SelectSingleNode("/m:Package/m:Dependencies/m:PackageDependency[@Name='Microsoft.VCLibs.140.00.UWPDesktop']", $ns)
                if (-not $vcLibs) {
                    throw "Manifest is missing Microsoft.VCLibs.140.00.UWPDesktop dependency."
                }

                $startupTask = $xml.SelectSingleNode("//desktop:StartupTask[@TaskId='MusicAssistantStartup']", $ns)
                if (-not $startupTask) {
                    throw "Manifest is missing MusicAssistantStartup desktop:StartupTask."
                }

                return [string]$identity.ProcessorArchitecture
            }
            finally {
                $sliceZip.Dispose()
            }
        }

        $expectedArches = @($detectedArches | Sort-Object) -join ','
        if ($isBundle) {
            $bundleZip = [System.IO.Compression.ZipFile]::OpenRead($packagePath)
            try {
                $sliceEntries = @($bundleZip.Entries | Where-Object { $_.FullName -like '*.msix' })
                if ($sliceEntries.Count -ne $resolvedStagingDirs.Count) {
                    throw "Expected $($resolvedStagingDirs.Count) .msix slice(s) in bundle, found $($sliceEntries.Count)."
                }
                $actualSliceArches = @()
                foreach ($entry in $sliceEntries) {
                    $extractedSlice = Join-Path $tempDir $entry.Name
                    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $extractedSlice, $true)
                    $actualSliceArches += Test-MsixSlice -MsixFile $extractedSlice -ExpectedName $IdentityName -ExpectedPublisher $Publisher -ExpectedVersion $msixVersion
                }
                $actualArches = @($actualSliceArches | Sort-Object) -join ','
                if ($actualArches -ne $expectedArches) {
                    throw "Bundle slice architectures mismatch: expected [$expectedArches], got [$actualArches]."
                }
            }
            finally {
                $bundleZip.Dispose()
            }
        }
        else {
            $actualArch = Test-MsixSlice -MsixFile $packagePath -ExpectedName $IdentityName -ExpectedPublisher $Publisher -ExpectedVersion $msixVersion
            if ($actualArch -ne $expectedArches) {
                throw "Package architecture mismatch: expected '$expectedArches', got '$actualArch'."
            }
        }

        if ($uploadPath) {
            $verifyUpload = [System.IO.Compression.ZipFile]::OpenRead($uploadPath)
            try {
                $bundleCount = @($verifyUpload.Entries | Where-Object { $_.FullName -like '*.msixbundle' -or $_.FullName -like '*.msix' }).Count
                $symEntries = @($verifyUpload.Entries | Where-Object { $_.FullName -like '*.appxsym' })
                if ($bundleCount -ne 1) {
                    throw "Expected exactly 1 package entry in .msixupload, found $bundleCount."
                }
                if ($symEntries.Count -ne $resolvedSymbolFiles.Count) {
                    throw "Expected $($resolvedSymbolFiles.Count) .appxsym entry(ies) in .msixupload, found $($symEntries.Count)."
                }
                foreach ($symEntry in $symEntries) {
                    $extractedSym = Join-Path $tempDir $symEntry.Name
                    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($symEntry, $extractedSym, $true)
                    $symZip = [System.IO.Compression.ZipFile]::OpenRead($extractedSym)
                    try {
                        $pdbEntries = @($symZip.Entries | Where-Object { $_.FullName -like '*.pdb' })
                        if ($pdbEntries.Count -lt 1) {
                            throw "Symbol archive '$($symEntry.Name)' does not contain a .pdb file."
                        }
                    }
                    finally {
                        $symZip.Dispose()
                    }
                }
            }
            finally {
                $verifyUpload.Dispose()
            }
        }

        Write-Host 'Verified MSIX package layout, manifest, and symbol archives.'
    }

    Write-Host "Created package: $packagePath"
    if ($uploadPath) {
        Write-Host "Created Store upload archive: $uploadPath"
    }
}
finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
