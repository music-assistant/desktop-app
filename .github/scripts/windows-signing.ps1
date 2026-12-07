param(
    [Parameter(Mandatory)][ValidateSet('Prepare', 'Sign')][string]$Mode,
    [string]$File
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$signingDirectory = Join-Path $env:RUNNER_TEMP 'windows-signing'
$metadata = Join-Path $signingDirectory 'metadata.json'

if ($Mode -eq 'Prepare') {
    New-Item -ItemType Directory -Path $signingDirectory | Out-Null
    $packages = @(
        @{
            Name = 'microsoft.windows.sdk.buildtools'; Version = '10.0.26100.4188'; Folder = 'sdk'
            Hash = '180deb372659029864c10a0c04787833234d64aacd1d2c0661d2c00295d8e022'
        },
        @{
            Name = 'microsoft.artifactsigning.client'; Version = '1.0.128'; Folder = 'client'
            Hash = '74bd7d27e6ce1051409c38d9b46bc8df0400ecd643d51ffbf2ac00869061e40b'
        }
    )
    foreach ($package in $packages) {
        $archive = Join-Path $signingDirectory "$($package.Folder).zip"
        $name = $package.Name
        $version = $package.Version
        Invoke-WebRequest "https://api.nuget.org/v3-flatcontainer/$name/$version/$name.$version.nupkg" -OutFile $archive
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $package.Hash) {
            throw "Hash mismatch for $name $version"
        }
        Expand-Archive -LiteralPath $archive -DestinationPath (Join-Path $signingDirectory $package.Folder)
    }
    @{
        Endpoint = 'https://swn.codesigning.azure.net/'
        CodeSigningAccountName = 'openhomefoundation'
        CertificateProfileName = 'ohf-public'
        # Only the Azure CLI session created by the OIDC login may sign.
        ExcludeCredentials = @('EnvironmentCredential', 'WorkloadIdentityCredential',
            'ManagedIdentityCredential', 'SharedTokenCacheCredential', 'VisualStudioCredential',
            'VisualStudioCodeCredential', 'AzurePowerShellCredential',
            'AzureDeveloperCliCredential', 'InteractiveBrowserCredential')
    } | ConvertTo-Json | Set-Content -LiteralPath $metadata -Encoding utf8NoBOM
    $config = Join-Path $signingDirectory 'tauri-signing.json'
    @{
        bundle = @{
            windows = @{
                signCommand = @{
                    cmd = 'pwsh'
                    args = @('-NoLogo', '-NoProfile', '-NonInteractive', '-File',
                        $PSCommandPath, '-Mode', 'Sign', '-File', '%1')
                }
            }
        }
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $config -Encoding utf8NoBOM
    # tauri-action's argument parser would drop backslashes.
    return ($config -replace '\\', '/')
}

# The dlib has no arm64 build, so both runners use the x64 tools (emulated on arm64).
$signTool = Join-Path $signingDirectory 'sdk/bin/10.0.26100.0/x64/signtool.exe'
$dlib = Join-Path $signingDirectory 'client/bin/x64/Azure.CodeSigning.Dlib.dll'

# Tauri only reports the stderr of its sign command, and SignTool prints the
# reason for a failure on stdout.
& $signTool sign /fd SHA256 /tr http://timestamp.acs.microsoft.com /td SHA256 `
    /dlib $dlib /dmdf $metadata /d 'Music Assistant' /v $File |
    ForEach-Object { [Console]::Error.WriteLine($_) }
if ($LASTEXITCODE -ne 0) { throw "SignTool signing failed: $LASTEXITCODE" }

$signature = Get-AuthenticodeSignature -LiteralPath $File
$publisher = if ($null -eq $signature.SignerCertificate) { $null } else {
    $signature.SignerCertificate.GetNameInfo('SimpleName', $false)
}
if ($signature.Status -ne 'Valid' -or $null -eq $signature.TimeStamperCertificate -or
    $publisher -cne 'Open Home Foundation') {
    throw "Expected a valid, timestamped signature from Open Home Foundation, got $($signature.Status) from ${publisher}: $File"
}
