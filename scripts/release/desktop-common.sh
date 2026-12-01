# Shared helpers of the desktop-*.sh scripts. Source this file. Do not run it.

desktop_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
desktop_ui="$desktop_root/ui"

# The version of the UI workspace (`[workspace.package] version` in ui/Cargo.toml).
desktop_version() {
  sed -n '/^\[workspace.package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p;}' "$desktop_ui/Cargo.toml" | head -n 1
}

# Where the packages go. Default: dist/ in the repository (git ignores it).
desktop_dist() {
  local dir="${PERRY_DIST_DIR:-$desktop_root/dist}"
  mkdir -p "$dir"
  (cd "$dir" && pwd)
}

# Check that Zig 0.17 is available. The build of libghostty-vt needs it. Set ZIG to a path.
desktop_need_zig() {
  local zig=${ZIG:-zig} version
  if ! version=$("$zig" version 2>/dev/null); then
    echo "Zig 0.17 is missing. Put zig on PATH or set ZIG (see ui/README.md)." >&2
    return 1
  fi
  case "$version" in
    0.17.*) ;;
    *)
      echo "Zig 0.17 is needed, but '$zig' is version $version (see ui/README.md)." >&2
      return 1
      ;;
  esac
  export ZIG=$zig
}

# Build the release binary: desktop_build [target]. The binary is then in
# $CARGO_TARGET_DIR (default ui/target) /[target/]release/perry-desktop[.exe].
desktop_build() {
  local target=${1:-}
  desktop_need_zig
  (
    cd "$desktop_ui"
    if [ -n "$target" ]; then
      rustup target add "$target"
      cargo build --release --locked -p perry-desktop --target "$target"
    else
      cargo build --release --locked -p perry-desktop
    fi
  )
}

# The directory of the release binary: desktop_bin_dir [target].
desktop_bin_dir() {
  local base=${CARGO_TARGET_DIR:-$desktop_ui/target}
  if [ -n "${1:-}" ]; then
    echo "$base/$1/release"
  else
    echo "$base/release"
  fi
}
