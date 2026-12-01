#!/usr/bin/env bash
# Build the Linux desktop package: a tarball with the binary, a .desktop file and the icon.
#
#   scripts/release/desktop-linux.sh [--skip-build]
#
# The script builds for the machine that runs it (x86_64 or aarch64 Linux, glibc). The output is
# dist/perry-desktop-<version>-linux-<x86_64|aarch64>.tar.gz (PERRY_DIST_DIR changes the directory).
#
# Build dependencies: see .github/workflows/desktop.yml (the apt list), and Zig 0.17.
# Runtime libraries: see the README in the tarball.
set -euo pipefail

[ "$(uname -s)" = "Linux" ] || { echo "desktop-linux: Linux only" >&2; exit 1; }
# shellcheck source=desktop-common.sh
. "$(dirname "$0")/desktop-common.sh"

build=1
while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) build=0; shift ;;
    -h | --help) sed -n '2,9p' "$0"; exit 0 ;;
    *) echo "desktop-linux: unknown argument: $1" >&2; exit 2 ;;
  esac
done

case "$(uname -m)" in
  x86_64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) echo "desktop-linux: unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

version=$(desktop_version)
[ -n "$version" ] || { echo "desktop-linux: cannot read the version" >&2; exit 1; }
dist=$(desktop_dist)
name="perry-desktop-$version-linux-$arch"

if [ "$build" = 1 ]; then
  echo "desktop-linux: build perry-desktop $version"
  desktop_build
fi
bin="$(desktop_bin_dir)/perry-desktop"
[ -x "$bin" ] || { echo "desktop-linux: $bin is missing" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
pkg="$work/$name"
mkdir -p "$pkg"
install -m 0755 "$bin" "$pkg/perry-desktop"
install -m 0644 "$desktop_root/assets/icon/png/perry-256.png" "$pkg/perry.png"
install -m 0644 "$desktop_root/LICENSE-MIT" "$desktop_root/LICENSE-APACHE" "$pkg/"

cat > "$pkg/perry-desktop.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Perry
Comment=Client for Perry servers
Exec=perry-desktop
Icon=perry
Terminal=false
Categories=Development;
StartupWMClass=perry-desktop
DESKTOP

cat > "$pkg/install.sh" <<'INSTALL'
#!/bin/sh
# Install Perry for the current user in ~/.local (no root needed).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix="${PREFIX:-$HOME/.local}"
mkdir -p "$prefix/bin" "$prefix/share/applications" "$prefix/share/icons/hicolor/256x256/apps"
install -m 0755 "$here/perry-desktop" "$prefix/bin/perry-desktop"
install -m 0644 "$here/perry.png" "$prefix/share/icons/hicolor/256x256/apps/perry.png"
# The Exec line of the installed file has the full path, so the menu finds the program.
# The path is in quotes, so that a space in it is safe.
sed "s|^Exec=.*|Exec=\"$prefix/bin/perry-desktop\"|" "$here/perry-desktop.desktop" \
  > "$prefix/share/applications/perry-desktop.desktop"
echo "Perry is in $prefix/bin/perry-desktop. Make sure that $prefix/bin is in your PATH."
INSTALL
chmod 0755 "$pkg/install.sh"

cat > "$pkg/README.txt" <<README
Perry desktop $version for Linux ($arch)

Start:    ./perry-desktop
Install:  ./install.sh   (copies the program, the icon and the menu entry to ~/.local)
Log:      \$XDG_DATA_HOME/perry/desktop.log (default ~/.local/share/perry/desktop.log)

Needs a glibc Linux (Ubuntu 24.04 or newer, or a distribution of the same age), with X11 or
Wayland. These shared libraries must be installed (the app links some of them, and loads the others
when it starts):

  libxkbcommon, libxkbcommon-x11, libwayland-client (for Wayland), libxcb (for X11),
  libfontconfig, libvulkan (the Vulkan loader) with a working Vulkan driver (Mesa
  for Intel/AMD, the NVIDIA driver), libasound (ALSA). libdbus is not needed.

Sign-in tokens go to the Secret Service of the desktop (GNOME Keyring or KWallet). If the
system has none, sign-in fails. Then start the app with PERRY_CREDENTIALS=memory (the app
keeps the token in memory, and you sign in again at each start).

On Ubuntu:  sudo apt install libxkbcommon-x11-0 libwayland-client0 libxcb1 libfontconfig1 \\
                              libvulkan1 mesa-vulkan-drivers libasound2t64 gnome-keyring
README

tar -C "$work" -czf "$dist/$name.tar.gz" "$name"
echo "desktop-linux: made $dist/$name.tar.gz"
