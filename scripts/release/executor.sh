#!/usr/bin/env bash
# Build and package the perry-executor binary for one target (design-v7 section 4).
#
#   scripts/release/executor.sh <target>         build and package one target
#   scripts/release/executor.sh --installers     copy the install scripts to dist/ with the version set
#
# Targets: x86_64-unknown-linux-musl, aarch64-unknown-linux-musl, aarch64-apple-darwin,
#          x86_64-apple-darwin, x86_64-pc-windows-msvc, aarch64-pc-windows-msvc.
# Output: dist/perry-executor-<version>-<target>.tar.gz (.zip on Windows) and a .sha256 file.
#
# The Linux targets build with cargo-zigbuild, so they need `zig` and `cargo-zigbuild` on PATH.
# Set DIST to change the output directory. Set PERRY_EXECUTOR_SKIP_RUSTUP=1 to skip the
# `rustup target add` step.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
dist="${DIST:-$root/dist}"

version=$(sed -n '/^\[workspace.package\]/,/^\[/{s/^version = "\(.*\)"/\1/p;}' Cargo.toml | head -n1)
if [ -z "$version" ]; then
  echo "cannot read the version from Cargo.toml" >&2
  exit 1
fi

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

case "${1:-}" in
  -h | --help | '')
    sed -n '2,14p' "$0"
    exit 0
    ;;
  --installers)
    mkdir -p "$dist"
    for f in install-executor.sh install-executor.ps1; do
      sed "s/^\(DEFAULT_VERSION=\"\)[^\"]*\"/\1$version\"/; s/^\(\\\$DefaultVersion = '\)[^']*'/\1$version'/" \
        "scripts/$f" >"$dist/$f"
      chmod 755 "$dist/$f"
      echo "wrote $dist/$f"
    done
    exit 0
    ;;
esac

target=$1
case "$target" in
  x86_64-unknown-linux-musl | aarch64-unknown-linux-musl) build=zigbuild ;;
  aarch64-apple-darwin | x86_64-apple-darwin) build=build ;;
  x86_64-pc-windows-msvc | aarch64-pc-windows-msvc) build=build ;;
  *)
    echo "unknown target: $target" >&2
    exit 2
    ;;
esac

if [ "${PERRY_EXECUTOR_SKIP_RUSTUP:-0}" != 1 ] && command -v rustup >/dev/null 2>&1; then
  rustup target add "$target"
fi

cargo "$build" --release --locked --target "$target" -p perry-executor

target_dir="${CARGO_TARGET_DIR:-$root/target}"
case "$target" in
  *windows*) exe=perry-executor.exe ;;
  *) exe=perry-executor ;;
esac
bin="$target_dir/$target/release/$exe"
test -f "$bin" || {
  echo "the build made no $bin" >&2
  exit 1
}

name="perry-executor-$version-$target"
stage=$(mktemp -d)
trap 'rm -rf "${stage:?}"' EXIT
mkdir -p "$stage/$name" "$dist"
cp "$bin" "$stage/$name/$exe"
cp LICENSE-MIT LICENSE-APACHE "$stage/$name/"

# The archive holds the files in a directory with the name of the archive.
case "$target" in
  *windows*)
    archive="$name.zip"
    rm -f "${dist:?}/${archive:?}"
    if command -v zip >/dev/null 2>&1; then
      (cd "$stage" && zip -qr "$dist/$archive" "$name")
    else
      # PowerShell needs Windows paths. Git Bash gives paths such as /d/a/...
      src="$stage/$name"
      dst="$dist/$archive"
      if command -v cygpath >/dev/null 2>&1; then
        src=$(cygpath -w "$src")
        dst=$(cygpath -w "$dst")
      fi
      # Windows PowerShell 5.1 writes backslashes in the entry names. PowerShell 7 (pwsh) does not.
      ps=powershell
      command -v pwsh >/dev/null 2>&1 && ps=pwsh
      "$ps" -NoProfile -Command "Compress-Archive -Path '$src' -DestinationPath '$dst'"
    fi
    ;;
  *)
    archive="$name.tar.gz"
    tar -C "$stage" -czf "$dist/$archive" "$name"
    ;;
esac

printf '%s  %s\n' "$(sha256_of "$dist/$archive")" "$archive" >"$dist/$archive.sha256"
echo "wrote $dist/$archive"
