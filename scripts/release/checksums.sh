#!/usr/bin/env bash
# Make SHA256SUMS for the release files in one directory.
#
#   scripts/release/checksums.sh <version> <directory>
#
# The script checks that the directory has exactly the files of the release (see design-v7
# section 4), adds an entry for each file to <directory>/SHA256SUMS (sorted by name), checks the
# file with the sha256 tool, and deletes the per-archive *.sha256 files. For an executor
# archive, it first compares the entry of its .sha256 file with the new checksum. The format of
# each line is "<hash>  <file name>". The install scripts read this format.
set -euo pipefail

version=${1:?usage: checksums.sh <version> <directory>}
dir=${2:?usage: checksums.sh <version> <directory>}
cd "$dir"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

expected=(
  "perry-desktop-$version-macos-arm64.dmg"
  "perry-desktop-$version-macos-x86_64.dmg"
  "perry-desktop-$version-windows-x86_64.zip"
  "perry-desktop-$version-linux-x86_64.tar.gz"
  "perry-desktop-$version-linux-aarch64.tar.gz"
  "perry-executor-$version-x86_64-unknown-linux-musl.tar.gz"
  "perry-executor-$version-aarch64-unknown-linux-musl.tar.gz"
  "perry-executor-$version-aarch64-apple-darwin.tar.gz"
  "perry-executor-$version-x86_64-apple-darwin.tar.gz"
  "perry-executor-$version-x86_64-pc-windows-msvc.zip"
  "perry-executor-$version-aarch64-pc-windows-msvc.zip"
  "install-executor.sh"
  "install-executor.ps1"
  "perry-web-$version.tar.gz"
  "perry-deploy-$version.tar.gz"
)

# PERRY_RELEASE_ALLOW_MISSING=1 allows a directory with only some of the files (a local dry run).
status=0
for f in "${expected[@]}"; do
  if [ ! -f "$f" ]; then
    if [ "${PERRY_RELEASE_ALLOW_MISSING:-0}" = 1 ]; then
      echo "checksums: warning: $f is missing" >&2
    else
      echo "checksums: $f is missing" >&2
      status=1
    fi
  fi
done
# A file that is not in the list is an error, so that a wrong name does not go into the release.
for f in *; do
  [ -f "$f" ] || { echo "checksums: $f is not a file" >&2; status=1; continue; }
  case "$f" in
    SHA256SUMS | *.sha256) continue ;;
  esac
  found=0
  for e in "${expected[@]}"; do [ "$e" = "$f" ] && found=1; done
  if [ "$found" = 0 ]; then
    echo "checksums: $f is not a file of the release" >&2
    status=1
  fi
done
[ "$status" = 0 ] || exit 1

: >SHA256SUMS.new
for f in "${expected[@]}"; do
  [ -f "$f" ] || continue
  sum=$(sha256_of "$f")
  if [ -f "$f.sha256" ]; then
    old=$(awk '{ print $1 }' "$f.sha256")
    if [ "$old" != "$sum" ]; then
      echo "checksums: $f does not match $f.sha256" >&2
      exit 1
    fi
  fi
  printf '%s  %s\n' "$sum" "$f" >>SHA256SUMS.new
done
LC_ALL=C sort -k2 SHA256SUMS.new >SHA256SUMS
rm -f SHA256SUMS.new ./*.sha256

if command -v sha256sum >/dev/null 2>&1; then
  sha256sum -c SHA256SUMS
else
  shasum -a 256 -c SHA256SUMS
fi
