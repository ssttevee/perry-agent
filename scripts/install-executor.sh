#!/bin/sh
# Install perry-executor on Linux or macOS and enroll it as a service.
#
#   curl -fsSL <release>/install-executor.sh | sh -s -- --url https://perry.example --token <token>
#
# Options of this script (it passes all other arguments to `perry-executor install`):
#   --version <x.y.z>   the release to install (the default is the release of this script)
#
# Environment:
#   PERRY_EXECUTOR_ARCHIVE      a local archive to install. No download.
#   PERRY_EXECUTOR_SHA256SUMS   a local SHA256SUMS file to check a local archive against
#   PERRY_EXECUTOR_INSTALL_DIR  where to put the program (the default is ~/.local/bin)
#   PERRY_EXECUTOR_RELEASE_URL  the base URL of the releases (for tests)
set -eu

DEFAULT_VERSION="0.0.1"
REPO_URL="${PERRY_EXECUTOR_RELEASE_URL:-https://github.com/ssttevee/perry-agent/releases/download}"

die() {
  echo "install-executor: $*" >&2
  exit 1
}

version="$DEFAULT_VERSION"
# Take --version out of the arguments. The rest go to `perry-executor install`.
n=$#
while [ "$n" -gt 0 ]; do
  arg=$1
  shift
  n=$((n - 1))
  case "$arg" in
    --version)
      [ "$n" -gt 0 ] || die "--version needs a value"
      version=$1
      shift
      n=$((n - 1))
      ;;
    --version=*) version=${arg#--version=} ;;
    *) set -- "$@" "$arg" ;;
  esac
done

os=$(uname -s)
cpu=$(uname -m)
case "$os" in
  Linux) os_part=unknown-linux-musl ;;
  Darwin) os_part=apple-darwin ;;
  *) die "unsupported OS: $os. On Windows use install-executor.ps1." ;;
esac
case "$cpu" in
  x86_64 | amd64) cpu_part=x86_64 ;;
  aarch64 | arm64) cpu_part=aarch64 ;;
  *) die "unsupported CPU: $cpu" ;;
esac
target="$cpu_part-$os_part"
archive="perry-executor-$version-$target.tar.gz"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d' ' -f1
  else
    die "no sha256sum or shasum found. Install one of them."
  fi
}

tmp=$(mktemp -d)
trap 'rm -rf "${tmp:?}"' EXIT INT TERM

if [ -n "${PERRY_EXECUTOR_ARCHIVE:-}" ]; then
  [ -f "$PERRY_EXECUTOR_ARCHIVE" ] || die "no such file: $PERRY_EXECUTOR_ARCHIVE"
  cp "$PERRY_EXECUTOR_ARCHIVE" "$tmp/$archive"
  if [ -n "${PERRY_EXECUTOR_SHA256SUMS:-}" ]; then
    cp "$PERRY_EXECUTOR_SHA256SUMS" "$tmp/SHA256SUMS"
  else
    echo "install-executor: warning: a local archive is not checked (set PERRY_EXECUTOR_SHA256SUMS)" >&2
  fi
else
  command -v curl >/dev/null 2>&1 || die "curl is not installed"
  base="$REPO_URL/v$version"
  echo "Downloading $archive"
  curl -fsSL -o "$tmp/$archive" "$base/$archive" || die "cannot download $base/$archive"
  curl -fsSL -o "$tmp/SHA256SUMS" "$base/SHA256SUMS" || die "cannot download $base/SHA256SUMS"
fi

if [ -f "$tmp/SHA256SUMS" ]; then
  expected=$(awk -v f="$archive" '{ n = $2; sub(/^\*/, "", n); if (n == f) { print $1; exit } }' "$tmp/SHA256SUMS")
  [ -n "$expected" ] || die "SHA256SUMS has no entry for $archive"
  actual=$(sha256_of "$tmp/$archive")
  [ "$expected" = "$actual" ] || die "the checksum of $archive does not match (expected $expected, got $actual)"
  echo "Checksum OK"
fi

tar -xzf "$tmp/$archive" -C "$tmp" || die "cannot extract $archive"
bin=$(find "$tmp" -type f -name perry-executor | head -n 1)
[ -n "$bin" ] || die "the archive has no perry-executor program"

dir="${PERRY_EXECUTOR_INSTALL_DIR:-$HOME/.local/bin}"
mkdir -p "$dir"
# Write to a new name and rename. This works when the old program runs (the service).
cp "$bin" "$dir/perry-executor.new"
chmod 755 "$dir/perry-executor.new"
mv -f "$dir/perry-executor.new" "$dir/perry-executor"
echo "Installed $dir/perry-executor"

case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Note: $dir is not in your PATH. Add it to use perry-executor in a shell." ;;
esac

# Run the program (not exec): the trap must remove the temporary directory.
"$dir/perry-executor" install "$@"
