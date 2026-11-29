#!/usr/bin/env bash
# Run all local checks. There is no CI, so run this before you merge.
#
#   scripts/check-all.sh            fmt, clippy and tests for the root and ui/ workspaces,
#                                   and the wasm check of perry-web
#   scripts/check-all.sh --docker   also build the images of docker/server and docker/runner
#
# Set PERRY_GIT_WORKAROUND=1 when ~/.gitconfig rewrites GitHub URLs to SSH and cargo
# cannot fetch Zed.
set -euo pipefail

docker=0
for arg in "$@"; do
  case "$arg" in
    --docker) docker=1 ;;
    -h | --help)
      sed -n '2,9p' "$0"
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
  step "docker: server image"
  docker build -f docker/server/Dockerfile -t perry-server:check .
  step "docker: runner image"
  docker build -f docker/runner/Dockerfile -t perry-runner:check .
fi

printf '\nAll checks passed.\n'
