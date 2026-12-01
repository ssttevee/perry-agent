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

### What I did

- **Icon:** `assets/icon/perry.svg` (a white letter P on an indigo rounded square) and `perry-maskable.svg` (full-bleed, for the PWA). `scripts/release/make-icons.sh` makes `png/perry-{16..1024}.png`, `png/perry-maskable-{192,512}.png`, `perry.ico` and `perry.icns`. The outputs are in git. The script needs `rsvg-convert`, ImageMagick and (macOS) `iconutil`. WI-107 can use `assets/icon/png/perry-192.png`, `perry-512.png` and the maskable files.
- **macOS:** `scripts/release/desktop-macos.sh [--target aarch64-apple-darwin|x86_64-apple-darwin]` builds the release binary, makes `Perry.app` (id `dev.perry.desktop`, version from `ui/Cargo.toml`, icon, `LSMinimumSystemVersion` 13.0, no wrapper script, no CA file), signs it ad-hoc, checks the architecture and makes `dist/perry-desktop-<version>-macos-<arm64|x86_64>.dmg` with `hdiutil`. The keychain is on (the app does not set `PERRY_CREDENTIALS`). I built both dmgs on this Mac. The x86_64 cross build works on arm64 (Zig builds `libghostty-vt` for the target).
- **Linux:** `scripts/release/desktop-linux.sh` builds for the machine and makes `dist/perry-desktop-<version>-linux-<x86_64|aarch64>.tar.gz` with the binary, `perry-desktop.desktop`, `perry.png`, `install.sh` (user install to `~/.local`), `README.txt` and the licenses. I built the aarch64 tarball in an `ubuntu:24.04` container on this Mac (about 20 minutes with a busy machine). I did not build x86_64 (CI does it).
- **Windows:** `scripts/release/desktop-windows.ps1` builds and makes `dist/perry-desktop-<version>-windows-x86_64.zip`. `ui/desktop/build.rs` uses `winresource` (a Windows-only build dependency) for the icon and version information. `main.rs` has `windows_subsystem = "windows"` for release builds on Windows. I did NOT run these (no Windows machine, no `pwsh` here).
- **Workflow:** `.github/workflows/desktop.yml` (`workflow_call` and `workflow_dispatch`) with the jobs `macos` (macos-14, arm64 and x86_64 target), `windows` (windows-latest), `linux` (ubuntu-24.04 and ubuntu-24.04-arm). It installs Zig 0.17.0 with a SHA-256 check, caches cargo and `ui/target`, calls the scripts and uploads `dist/*` as artifacts (`perry-desktop-macos-arm64`, `-macos-x86_64`, `-windows-x86_64`, `-linux-x86_64`, `-linux-aarch64`). `actionlint` passes.
- **First start, fixes in the app:**
  - The release app had no log file. A GUI app on Windows has no stderr, and a macOS app that the user opens has no terminal. `ui/desktop/src/logging.rs` now writes `desktop.log` in the data directory (and to stderr when it is a terminal). A log bigger than 5 MiB moves to `desktop.log.1` at start. A panic goes to the log before the abort.
  - Linux had no window backend: `ui/Cargo.toml` did not enable the `wayland` and `x11` features of `gpui_platform`. I enabled both.
  - Linux used the kernel keyring (`linux-native`) for tokens. It does not survive a reboot. `crates/perry-client-core/Cargo.toml` now uses the Secret Service (`async-secret-service`, `crypto-rust`; pure Rust, no `libdbus`). If the desktop has no Secret Service, sign-in fails with a credentials error. `PERRY_CREDENTIALS=memory` is the work-around (in the tarball README).
  - Data directories (from the `directories` crate): macOS `~/Library/Application Support/dev.perry.Perry`, Linux `~/.local/share/perry`, Windows `%APPDATA%\perry\Perry\data`. `desktop.log` is in each.
- `ui/README.md` has a short section about the packages.

### Files of other items that I changed

- `crates/perry-client-core/Cargo.toml`: the `keyring` features (see above). This changes `Cargo.lock` and `ui/Cargo.lock` (new Linux-only crates such as `zbus`). If the lock files conflict at a merge, run `cargo metadata` in the root and in `ui/` to make them again.
- `ui/Cargo.toml`: the two `gpui_platform` features. (No change to the root `Cargo.toml`.)

### Checks I ran

- macOS arm64: `dist/perry-desktop-0.0.1-macos-arm64.dmg` (7.6 MB). I mounted it. `plutil -p` shows the keys above. `codesign -dv` shows `Identifier=dev.perry.desktop`, `Signature=adhoc`, `Mach-O thin (arm64)`. `codesign --verify --strict` passes. `otool -L` shows only system frameworks. I started `Perry.app/Contents/MacOS/perry-desktop` with `PERRY_DATA_DIR` set to a temp directory and `PERRY_SMOKE_EXIT_MS=4000`: it ran for 4 seconds, exited with code 0, and wrote `client.db` and `desktop.log` ("Perry desktop 0.0.1 starts, data directory ..."). I did not look at the window.
- macOS x86_64: the dmg builds (8.3 MB, `lipo -archs` check in the script). I did not run it (no Rosetta check).
- Linux aarch64 in `ubuntu:24.04`: `ldd` of the binary shows only `libxcb.so.1`, `libxkbcommon.so.0` and `libxkbcommon-x11.so.0` as missing in a bare image. The other libraries (Wayland, X11, Vulkan, fontconfig) load at run time. With the README packages installed and no display, the app starts, logs to `~/.local/share/perry/desktop.log` and keeps running (it does not crash and it has no window). `install.sh` makes a `.desktop` file with the full `Exec` path. I did not see a window on Linux.
- `actionlint .github/workflows/desktop.yml`: pass.

### Linux runtime libraries (for the README, WI-108)

Needs glibc (Ubuntu 24.04 or newer; the binary is built on 24.04). Needs: `libxkbcommon0`, `libxkbcommon-x11-0`, `libxcb1`, `libwayland-client0` (Wayland), `libfontconfig1`, `libvulkan1` and a Vulkan driver (`mesa-vulkan-drivers`, or the NVIDIA driver), `libasound2t64`, and a Secret Service (`gnome-keyring` or KWallet). Ubuntu: `sudo apt install libxkbcommon-x11-0 libwayland-client0 libxcb1 libfontconfig1 libvulkan1 mesa-vulkan-drivers libasound2t64 gnome-keyring`. Build dependencies (Ubuntu): `build-essential clang cmake pkg-config xz-utils libasound2-dev libfontconfig-dev libwayland-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libvulkan-dev` and Zig 0.17.

### What I did not do

- I did not run the Windows build, the x86_64 Linux build, or any workflow on GitHub.
- No GUI check with computer-use (as the orchestrator asked).
- I did not add a log level setting in the UI, or a log viewer.
- Windows arm64 desktop is not built (the design leaves it out; Zed's Windows backend on arm64 and `libghostty-vt` for `aarch64-windows` are not checked).
- No universal macOS binary (two dmgs, as design-v7 says).
- No `.deb` or AppImage.

### What the orchestrator must check by hand (macOS)

1. `open dist/perry-desktop-0.0.1-macos-arm64.dmg` (or mount it) and drag `Perry.app` to a folder, for example `~/Applications/`. Do not touch `Perry Dev.app`.
2. Start it: `xattr -dr com.apple.quarantine <path>/Perry.app` only if Gatekeeper blocks it (a local build is not quarantined, but a downloaded one is: then use right-click, Open, or System Settings > Privacy and Security > Open Anyway).
3. Check that the window opens and shows the server list (empty on a new data directory). The app name in the menu bar and the Dock icon must be "Perry" with the P icon.
4. Add the server `https://perry.192-0-2-10.sslip.io:9443` and sign in. The server CA is private: the release app does not include it. Use a copy that works with your CA: either add the CA to the login keychain (Keychain Access, trust for SSL), or start the binary from a terminal with `SSL_CERT_FILE=<ca.crt> /Applications/Perry.app/Contents/MacOS/perry-desktop`. Then sign in as `alice`.
5. The keychain asks for access at the first token write (ad-hoc signature: click "Always Allow"). Quit the app, start it again and check that it is still signed in (the token is in the keychain).
6. Check `~/Library/Application Support/dev.perry.Perry/desktop.log` (it has the start line and no token). Use a throw-away user if you do not want to keep `dev.perry.Perry` data.

### What the user must test (Windows and Linux)

Windows 10 or 11, x86_64: (1) Run `scripts/release/desktop-windows.ps1` (needs Rust, Visual Studio Build Tools and Zig 0.17), or take the CI zip. (2) Unzip. In the file properties of `perry-desktop.exe` check the icon, the product name "Perry" and the version 0.0.1. (3) Double-click: no console window must open. SmartScreen says "Windows protected your PC": More info, Run anyway. (4) The window opens and shows the server list. Add a server and sign in. (5) Sign in survives a restart (Windows Credential Manager, an entry with the service name `perry-desktop`). (6) `%APPDATA%\perry\Perry\data\desktop.log` exists. (7) Check GPU start on a machine without a good GPU (the DirectX backend of Zed needs DirectX 11 or newer). If the build fails in CI, the likely causes are `fxc.exe` of the Windows SDK (set `GPUI_FXC_PATH`) and the Zig download.

Linux (Ubuntu 24.04 or newer, X11 and Wayland, x86_64 and aarch64): (1) Install the runtime libraries above. (2) Unpack, run `./perry-desktop`. Check the window on X11 and on Wayland. (3) Run `./install.sh` and find Perry in the application menu with the icon. (4) Sign in, restart, and check that you are still signed in (needs GNOME Keyring or KWallet running and unlocked). Reboot and check again. (5) Without a Secret Service, sign-in must fail with a clear message in the app, and `PERRY_CREDENTIALS=memory ./perry-desktop` must work. (6) Check `~/.local/share/perry/desktop.log`.

## Follow-ups

- Show a dialog when the app cannot start (today: the error goes to the log and stderr only, a Windows release user sees nothing).
- Make the "no Secret Service" error on Linux visible in the sign-in dialog with a hint (today it is the raw credentials error text).
- A log size limit while the app runs (today the rotation is at start only).
- Code signing and notarization for macOS and Windows (out of scope for v0.0.1).
- A trusted-CA setting in the app (a file or the OS store) so that a private-CA server works without `SSL_CERT_FILE`. The release app uses the OS roots (`rustls-tls-native-roots`), so a CA in the OS store works.
- Windows arm64 desktop build and a Linux AppImage or `.deb`.
- WI-108: call `desktop.yml` from `release.yml`, take the artifacts `perry-desktop-*`, and add the Linux library list and the "not notarized" steps to the README.
