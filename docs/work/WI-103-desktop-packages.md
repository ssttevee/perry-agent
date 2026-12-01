# WI-103: Desktop packages for macOS, Windows and Linux

- Status: in-progress
- Wave: 30
- Depends on: —
- Path: `ui/desktop/` packaging files, `assets/icon/`, `scripts/release/desktop-*`, `.github/workflows/desktop.yml`
- Branch: ssttevee/desktop-packages
## Goal

See `docs/design-v7.md` sections 2, 4 and 8. Make the desktop app into packages that a user can download and open, without code signing.

## Scope

- An app icon: `assets/icon/perry.svg` and the PNG sizes, an `.icns` for macOS and an `.ico` for Windows. A simple, clean mark (the letter P or a pear shape is fine). WI-107 uses the same icon for the PWA.
- macOS: `scripts/release/desktop-macos.sh` builds a release `Perry.app` (bundle id `dev.perry.desktop`, version from Cargo, the icon, `LSMinimumSystemVersion`, the keychain is on), ad-hoc signs it, and makes a `.dmg` with `hdiutil` (arm64 and x86_64). Look at `ui/scripts/macos-dev-app.sh` for the bundle layout. A release build must not bake in a local CA.
- Windows: `scripts/release/desktop-windows.ps1` (or a bash script that runs in Git Bash on the CI runner) builds `perry-desktop.exe` with the icon and version resources (for example `winresource` in a build script), with `windows_subsystem = "windows"` for release, and makes a zip.
- Linux: `scripts/release/desktop-linux.sh` builds a tarball with the binary, a `.desktop` file and the icon. Write the runtime libraries in the README section of the item log (for example `libxkbcommon`, `libvulkan`, Wayland or X11).
- `.github/workflows/desktop.yml` (`workflow_call` and `workflow_dispatch`): build on `macos-14` (arm64 and x86_64 cross target), `windows-latest`, `ubuntu-24.04` and `ubuntu-24.04-arm`. Install the build dependencies that the pinned Zed revision needs on each OS (look at Zed's own CI and `script/linux` for that revision). Upload the packages as workflow artifacts.
- Check what the desktop app does on its first start on each OS (data directory, keychain or credentials store, the log file) and fix what breaks in a release build.

## Acceptance criteria

- The macOS `.dmg` builds on this Mac. The app in it opens, shows the server list, and can sign in to the local stack (use the computer-use check of the orchestrator memory, or write what the orchestrator must check by hand).
- The Linux tarball builds in a Docker container on this Mac (arm64), or the log says why it cannot.
- `actionlint` passes for the workflow. The Windows build is checked in CI later by the orchestrator; write what the user must test on Windows.
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
