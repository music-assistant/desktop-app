# Music Assistant Desktop App Contributing Guide

Thank you for your interest in contributing to the Music Assistant Desktop App! This guide will provide you with the necessary information to get started.

## Background Information

The Music Assistant Desktop App is built with [Tauri](https://v2.tauri.app/). It wraps the Music Assistant frontend (hosted on your MA server) in a native webview, while providing additional native features like audio playback via the Sendspin protocol, system media controls, and Discord Rich Presence.

### Architecture

Below are some of the important files and folders used by the Desktop App:

```
desktop-app
├── app-icon.png - Application icon
├── music-assistant.desktop - Desktop file for Linux
├── package.json - Node.js dependencies and scripts
├── README.md
└── src-tauri - Tauri folder
    ├── build.rs - Build script
    ├── capabilities - Tauri capability definitions
    ├── Cargo.lock
    ├── Cargo.toml - Rust dependencies
    ├── Entitlements.plist - Entitlements file for macOS builds
    ├── macos/hardened-runtime.entitlements - Entitlements of the signed macOS app
    ├── icons - Application icons for various platforms
    ├── resources - HTML resources for settings/login pages
    ├── src - Tauri backend source code
    │   ├── lib.rs - Main Tauri application
    │   ├── main.rs - Application entry point
    │   ├── sendspin/ - Native Sendspin client for audio playback
    │   │   ├── mod.rs - Main Sendspin client implementation
    │   │   ├── devices.rs - Audio device enumeration
    │   │   └── protocol.rs - Sendspin protocol handling
    │   ├── media_controls.rs - OS media controls integration
    │   ├── now_playing.rs - Now-playing state management
    │   ├── discord_rpc.rs - Discord Rich Presence integration
    │   ├── mdns_discovery.rs - Server discovery via mDNS
    │   ├── room_correction.rs - Microphone recording for room correction
    │   ├── settings.rs - Settings management
    │   └── sign_in_listener.rs - Sign-in through the system browser
    ├── target - Build output folder
    └── tauri.conf.json - Tauri configuration
```

### Key Features

The desktop app provides these native features on top of the web frontend:

- **Sendspin Audio Client**: Native bit-perfect audio playback via the Sendspin protocol with audio device selection
- **System Media Controls**: Integrates with macOS Control Center, Windows Media Controls, and Linux MPRIS
- **Discord Rich Presence**: Shows currently playing track on Discord
- **Room Correction Recording**: Streams a microphone or audio interface input to the server to measure a room
- **Server Discovery**: Automatic discovery of Music Assistant servers via mDNS
- **System Tray**: Background operation with tray icon and playback controls
- **Browser Sign-In**: Signs in with an identity provider in the system browser and receives the answer on the loopback interface

### How It Works

1. On first launch, the app discovers or prompts the user to enter the URL of their Music Assistant server
2. The server URL and settings are stored locally for subsequent launches
3. The app opens a WebView pointing to the Music Assistant frontend served by the user's server
4. Native Sendspin client connects to the server for audio playback
5. Now-playing information is shared with media controls and Discord

### Signing In Through the System Browser

On a direct connection to a server, a sign-in with an identity provider or Home Assistant opens in the system browser, where the user's sessions and passkeys are ([RFC 8252](https://datatracker.ietf.org/doc/html/rfc8252)). Over Remote Access it stays in the app window. The web app drives it with four commands (`sign_in_listener.rs`):

| Command                   | Argument    | Result                                                                                                |
| ------------------------- | ----------- | ----------------------------------------------------------------------------------------------------- |
| `start_sign_in_listener`  |             | The return URL, `http://127.0.0.1:<port>/auth/callback`                                               |
| `open_sign_in_page`       | `url`       | Opens an `http` or `https` address in the system browser                                              |
| `wait_for_sign_in_return` | `returnUrl` | `state` with a `code`, or with an `error` and `error_description`; `null` once the listener is closed |
| `stop_sign_in_listener`   | `returnUrl` | Closes the listener                                                                                   |

One listener is open at a time. It closes after the browser returned, after 10 minutes, when it is stopped and when another one starts. The web app holds the PKCE verifier and exchanges the code itself.

## Prerequisites

Before you begin, please ensure that you have the following installed:

- [Rust](https://www.rust-lang.org/tools/install) (1.90 or later)
- Node.js
- Yarn or npm
- [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

## Getting Started

To contribute to the Music Assistant Desktop App, follow these steps:

1. Fork the repository on GitHub.
2. Clone your forked repository to your local machine: `git clone [github link]`
3. Install the project dependencies by running `yarn install` or `npm install`.
4. Start the development server by running `yarn dev` or `npm run dev`.

Note: You will need a running Music Assistant server to test the app.

## Code Quality

This project uses automated linting and formatting tools to maintain code quality. Pre-commit hooks are automatically installed when you run `yarn install`.

### Pre-commit Hooks

After running `yarn install`, git hooks are automatically set up via Husky. On every commit, the following checks run:

- **Prettier**: Auto-formats staged JS/HTML/JSON/MD files
- **Rustfmt**: Checks Rust code formatting
- **Clippy**: Lints Rust code (pedantic mode)
- **Flatpak Cargo sources**: Verifies `packaging/flatpak/cargo-sources.json` is regenerated when Rust dependencies change

If any check fails, the commit will be blocked until the issues are fixed.

### Manual Linting and Formatting

You can also run linting and formatting manually:

```bash
# Run all linters
yarn lint

# Format all code
yarn format

# Rust only
yarn lint:rust      # Check Rust code with Clippy
yarn format:rust    # Format Rust code with rustfmt

# Flatpak dependency source list
yarn lint:flatpak-cargo-sources       # Check generated cargo-sources.json is current
yarn generate:flatpak-cargo-sources   # Regenerate cargo-sources.json after Cargo.lock changes

# Frontend only (HTML/CSS/JS/JSON)
yarn lint:format    # Check formatting with Prettier
yarn format:prettier # Format with Prettier
```

### What Gets Checked

- **Rust code**: Formatted with `rustfmt`, linted with `clippy` (pedantic mode)
- **Rust dependencies**: `packaging/flatpak/cargo-sources.json` checked against `src-tauri/Cargo.lock`
- **HTML/CSS/JS/JSON/MD**: Formatted with Prettier

## Making Changes

When making changes, please follow these guidelines:

- Create a new branch for your changes.
- Make your changes and ensure that the code compiles without errors.
- Run `yarn lint` to check for linting issues before committing.
- Commit your changes with a descriptive commit message.
- Push your changes to your forked repository.
- Submit a pull request to the main repository.

## Releasing

The desktop app uses GitHub Actions for automated builds and releases. When a new GitHub Release is created, the CI/CD pipeline automatically builds binaries for all supported platforms and attaches them to the release.

The release workflow will automatically:

- Update version in `package.json` and `tauri.conf.json` from the tag
- Build binaries for Windows, macOS (Intel & ARM), and Linux (x64 & ARM64)
- Upload all artifacts to the release
- Generate the `latest.json` file for auto-updates
- Trigger Homebrew tap updates (if configured)

### Build Artifacts

The release workflow produces the following artifacts:

| Platform | Architecture          | Artifact              |
| -------- | --------------------- | --------------------- |
| Windows  | x64                   | `.msi`, `.exe` (NSIS) |
| macOS    | Intel (x64)           | `.dmg`, `.app`        |
| macOS    | Apple Silicon (ARM64) | `.dmg`, `.app`        |
| Linux    | x64                   | `.deb`, `.AppImage`   |
| Linux    | ARM64                 | `.deb`, `.AppImage`   |

### Code Signing (Optional)

For production releases, you can configure code signing by setting these repository secrets:

**macOS Code Signing:**

- `APPLE_CERTIFICATE`: Base64-encoded .p12 certificate
- `APPLE_CERTIFICATE_PASSWORD`: Certificate password
- `APPLE_SIGNING_IDENTITY`: Signing identity (e.g., "Developer ID Application: ...")
- `APPLE_ID`: Apple ID email for notarization
- `APPLE_PASSWORD`: App-specific password for notarization
- `APPLE_TEAM_ID`: Apple Developer Team ID

**Windows Code Signing:**

Release builds sign the app, installers and uninstaller with the Open Home Foundation's Azure Artifact Signing account (`openhomefoundation`, profile `ohf-public`, Switzerland North). They sign in through OIDC, so no secret is stored. This needs:

- A `release` environment, limited to `main` and release tags, with the variables `AZURE_CLIENT_ID`, `AZURE_TENANT_ID` and `AZURE_SUBSCRIPTION_ID`
- The repository's OIDC setting "Use immutable subject claim" turned on, because the Azure federated credential matches `repo:music-assistant@71128003/desktop-app@1139849367:environment:release`

**Tauri Updater Signing:**

- `TAURI_SIGNING_PRIVATE_KEY`: Private key for signing updates
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: Password for the private key

Updater artifact generation is enabled with `bundle.createUpdaterArtifacts` in `src-tauri/tauri.conf.json`. Keep this enabled for release builds; otherwise the workflow can upload installers, but it cannot publish the signed updater artifacts or `latest.json` used by installed clients.

### Auto-Updates

The app includes built-in auto-update support via Tauri's updater plugin. Updates are served from:

```
https://github.com/music-assistant/desktop-app/releases/latest/download/latest.json
```

Release assets should include `latest.json` plus the generated `.sig` files for updater bundles. If `latest.json` is missing from the latest GitHub Release, installed clients will not detect updates.

## Package Managers

### Homebrew (macOS)

Once the Homebrew tap is set up at `music-assistant/homebrew-tap`, users can install via:

```bash
brew tap music-assistant/tap
brew install --cask music-assistant/tap/music-assistant
```

To set up the Homebrew tap, see [.github/homebrew/README.md](.github/homebrew/README.md).

**Required secret:** `HOMEBREW_TAP_TOKEN` - A PAT with `repo` scope for the homebrew-tap repository.

The app's **Check for updates** tray item uses Tauri's native updater for macOS, Windows, and Linux AppImage builds. Other Linux package formats do not self-update and should be updated manually from the latest GitHub Release or by the user's package manager.

### Other Package Managers

**AUR (Arch Linux)**: Community members can maintain an AUR package using the AppImage or building from source.

**Winget (Windows)**: Submit manifests to the [winget-pkgs](https://github.com/microsoft/winget-pkgs) repository.

**Chocolatey (Windows)**: Create a package specification and publish to chocolatey.org.

## Reporting Issues

If you encounter any issues or have suggestions for improvement, please open an issue on the GitHub repository. Provide a clear and detailed description of the problem or suggestion.
