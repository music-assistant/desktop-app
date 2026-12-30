# Windows MSIX packaging

This directory contains the manifest template, visual assets, and scripts for
building an unsigned multi-architecture Microsoft Store `.msixupload` package
(`.msixbundle` + `x64`/`arm64` `.appxsym` symbols) using the
[Windows App Development CLI (`winapp`)](https://github.com/microsoft/WinAppCli).

## Prerequisites

Install the `winapp` CLI on Windows:

```powershell
winget install Microsoft.winappcli --source winget
```

## Regenerating MSIX icon assets

The PNG icons under `packaging/msix/Assets/` are generated from `app-icon.png`:

```powershell
pwsh -File packaging/msix/generate-assets.ps1
pwsh -File packaging/msix/generate-assets.ps1 -Check
```

## Building locally

Stage one or both architectures (compiles with `MUSIC_ASSISTANT_DISTRIBUTION=msix`
and release PDB symbols, disabling in-app self-updates and switching Launch at
Login to a Windows `StartupTask`):

```powershell
pwsh -File packaging/msix/stage-msix.ps1 -Arch x64 -Version 0.4.4
pwsh -File packaging/msix/stage-msix.ps1 -Arch arm64 -Version 0.4.4
```

Pack and verify the unsigned Store `.msixbundle` and `.msixupload`:

```powershell
pwsh -File packaging/msix/build-msixupload.ps1 `
  -StagingDirs packaging/msix/out/staging/x64,packaging/msix/out/staging/arm64 `
  -SymbolFiles (Get-ChildItem packaging/msix/out/symbols/*.appxsym).FullName `
  -Version 0.4.4
```

For a single-architecture local test package:

```powershell
pwsh -File packaging/msix/build-msixupload.ps1 `
  -StagingDirs packaging/msix/out/staging/x64 `
  -SymbolFiles (Get-ChildItem packaging/msix/out/symbols/*_x64.appxsym).FullName `
  -Version 0.4.4
```

## Partner Center identity values

`Package.appxmanifest` uses placeholder defaults until Partner Center values are
supplied via parameters or environment variables (or GitHub repository variables
in CI):

| Variable                      | Manifest field                                           |
| ----------------------------- | -------------------------------------------------------- |
| `MSIX_PACKAGE_IDENTITY_NAME`  | `Identity/@Name`                                         |
| `MSIX_PACKAGE_PUBLISHER`      | `Identity/@Publisher` (`CN=<GUID>`)                      |
| `MSIX_PUBLISHER_DISPLAY_NAME` | `Properties/PublisherDisplayName`                        |
| `MSIX_DISPLAY_NAME`           | `Properties/DisplayName` / `VisualElements/@DisplayName` |
| `MSIX_PHONE_PRODUCT_ID`       | `mp:PhoneIdentity/@PhoneProductId`                       |
| `MSIX_PHONE_PUBLISHER_ID`     | `mp:PhoneIdentity/@PhonePublisherId`                     |

Pass `-RequireStoreIdentity` to `build-msixupload.ps1` to fail if placeholder
GUIDs are still in use.

## CI output

`.github/workflows/build-packages.yml` builds `x64` and `arm64` MSIX payloads
and bundles them into the `windows-msixupload` GitHub Actions workflow artifact
(retained for 14 days). Because Store packages are unsigned (Partner Center
signs them on ingestion), the `.msixupload` is kept as a workflow artifact and
is not attached to GitHub Releases.

## Local registration & WACK testing

On Windows 11 with Developer Mode enabled, extract the built `.msix` and
register it locally without signing:

```powershell
Expand-Archive packaging/msix/out/<package>.msix -DestinationPath packaging/msix/out/unpacked-x64 -Force
Remove-Item packaging/msix/out/unpacked-x64/AppxBlockMap.xml, packaging/msix/out/unpacked-x64/'[Content_Types].xml' -ErrorAction SilentlyContinue
Add-AppxPackage -Register packaging/msix/out/unpacked-x64/AppxManifest.xml
```

To test signed `.msix` installation or run the Windows App Certification Kit
(`AppCertKit`) before uploading to Partner Center, sign a local test build with
a temporary dev certificate (`winapp cert generate --install-cert`).
