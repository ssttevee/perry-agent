#!/usr/bin/env bash
# The apt packages that build and test Perry on Debian and Ubuntu: the C libraries of the UI
# build (ui/), a C compiler and cmake. mise does not install them (see mise.toml).
#
#   scripts/dev/linux-deps.sh             print the apt-get command
#   scripts/dev/linux-deps.sh --install   run it with sudo (sudo is not used when you are root)
#   scripts/dev/linux-deps.sh --packages  print the package names, one on each line
#
# This is the one list of packages. .github/workflows/ci.yml and docker/workspace-dev/Dockerfile
# call this script. `perry-executor doctor --dev` prints the same command.
set -euo pipefail

packages=(
  build-essential
  clang
  cmake
  pkg-config
  xz-utils
  libasound2-dev
  libfontconfig-dev
  libwayland-dev
  libx11-xcb-dev
  libxcb1-dev
  libxkbcommon-dev
  libxkbcommon-x11-dev
  libvulkan-dev
)

usage() {
  sed -n '2,10p' "$0"
}

mode=print
case "${1:-}" in
  "") ;;
  --install) mode=install ;;
  --packages) mode=packages ;;
  -h | --help)
    usage
    exit 0
    ;;
  *)
    echo "linux-deps.sh: unknown argument: $1 (use --install, --packages or --help)" >&2
    exit 2
    ;;
esac
if [ "$#" -gt 1 ]; then
  echo "linux-deps.sh: use one argument at most" >&2
  exit 2
fi

case "$mode" in
  packages) printf '%s\n' "${packages[@]}" ;;
  print) echo "sudo apt-get update && sudo apt-get install -y --no-install-recommends ${packages[*]}" ;;
  install)
    sudo=()
    if [ "$(id -u)" -ne 0 ]; then sudo=(sudo); fi
    "${sudo[@]}" apt-get update
    "${sudo[@]}" apt-get install -y --no-install-recommends "${packages[@]}"
    ;;
esac
