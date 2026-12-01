#!/usr/bin/env bash
# Run all local checks. CI (.github/workflows/ci.yml) runs them too, through scripts/ci-check.sh.
#
#   scripts/check-all.sh            fmt, clippy and tests for the root and ui/ workspaces,
#                                   and the wasm check of perry-web
#   scripts/check-all.sh --docker   also build the images of docker/server and the workspace image in docker/runner.
#                                   The builds get the build arg CACHE_SUFFIX (the branch name,
#                                   made safe for a cache id), so that two branches do not share
#                                   a stale BuildKit target cache. PERRY_CACHE_SUFFIX sets it.
#
# Set PERRY_GIT_WORKAROUND=1 when ~/.gitconfig rewrites GitHub URLs to SSH and cargo
# cannot fetch Zed.
#
# The ui/ workspace needs Zig 0.17 (it builds libghostty-vt for ui/terminal). Put zig on PATH, or
# set ZIG to the path of the zig program. See ui/README.md.
set -euo pipefail

docker=0
for arg in "$@"; do
  case "$arg" in
    --docker) docker=1 ;;
    -h | --help)
      sed -n '2,13p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $arg (use --docker or --help)" >&2
      exit 2
      ;;
  esac
done

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

if [ "${PERRY_GIT_WORKAROUND:-0}" = 1 ]; then
  export GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true
fi

step() { printf '\n==> %s\n' "$*"; }

# libghostty-vt builds with Zig 0.17. The build script of libghostty-vt-sys reads ZIG, or uses
# `zig` from PATH. Stop early with a clear message instead of a build script error.
zig=${ZIG:-zig}
if ! zig_version=$("$zig" version 2>/dev/null); then
  echo "Zig 0.17 is missing. Put zig on PATH or set ZIG (see ui/README.md)." >&2
  exit 1
fi
case "$zig_version" in
  0.17.*) ;;
  *)
    echo "Zig 0.17 is needed, but '$zig' is version $zig_version (see ui/README.md)." >&2
    exit 1
    ;;
esac
export ZIG=$zig

step "root: cargo fmt --check"
cargo fmt --check
step "root: cargo clippy"
cargo clippy --all-targets --all-features -- -D warnings
step "root: cargo test"
cargo test --all-features

(
  cd "$root/ui"
  step "ui: cargo fmt --check"
  cargo fmt --check
  step "ui: cargo clippy"
  cargo clippy --all-targets -- -D warnings
  step "ui: cargo test"
  cargo test
  step "ui: wasm check"
  cargo check -p perry-web --target wasm32-unknown-unknown
)

if [ "$docker" = 1 ]; then
  # The branch name, with each character that a cache id does not like replaced by "-".
  # A detached HEAD has no branch name. Then the suffix is "detached".
  suffix="${PERRY_CACHE_SUFFIX:-$(git rev-parse --abbrev-ref HEAD 2>/dev/null || true)}"
  if [ -z "$suffix" ] || [ "$suffix" = HEAD ]; then suffix=detached; fi
  suffix="$(printf '%s' "$suffix" | tr -c 'A-Za-z0-9_.\n-' '-' | cut -c1-48)"
  step "docker: server image (cache suffix $suffix)"
  docker build --build-arg "CACHE_SUFFIX=$suffix" -f docker/server/Dockerfile -t perry-server:check .
  step "docker: workspace image (cache suffix $suffix)"
  docker build --build-arg "CACHE_SUFFIX=$suffix" -f docker/runner/Dockerfile -t perry-workspace:check .
fi

printf '\nAll checks passed.\n'
