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
# The script runs on Linux, macOS and Windows (Git Bash). It runs all steps, also after a failure.
# At the end it prints a summary of 40 lines or less: each step with ok, FAILED or skipped, and
# the names of the failed tests. The exit code is 1 when a step failed.
#
# Set PERRY_GIT_WORKAROUND=1 when ~/.gitconfig rewrites GitHub URLs to SSH and cargo
# cannot fetch Zed.
# Set PERRY_CACHE_DIR (an executor does this for each command) to keep the build output there:
# $PERRY_CACHE_DIR/target for the root workspace and $PERRY_CACHE_DIR/ui-target for ui/.
# A CARGO_TARGET_DIR that you set yourself wins for the root workspace.
# On Windows the root steps skip perry-git, perry-layers, perry-runner and perry-server (Unix only).
# Set PERRY_SKIP_UI=1 to skip the ui/ steps (for example on a machine without Zig).
#
# The ui/ workspace needs Zig 0.17 (it builds libghostty-vt for ui/terminal). mise.toml lists
# the tools (Zig, Node, shellcheck, actionlint). When mise is on PATH, the script runs
# `mise trust` and `mise install`, and then runs all steps with the tools of mise. Without mise,
# put zig on PATH, or set ZIG to the path of the zig program. See ui/README.md.
# Set PERRY_NO_MISE=1 to ignore mise. A ZIG that you set yourself wins over mise.
# To keep the tools of mise in a separate directory, set MISE_DATA_DIR, MISE_CACHE_DIR and
# MISE_CONFIG_DIR. The header of the output shows the path and the source of each tool.
set -uo pipefail

docker=0
for arg in "$@"; do
  case "$arg" in
    --docker) docker=1 ;;
    -h | --help)
      sed -n '2,29p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $arg (use --docker or --help)" >&2
      exit 2
      ;;
  esac
done

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root" || exit 1

case "$(uname -s)" in
  Linux*) os=linux ;;
  Darwin*) os=macos ;;
  MINGW* | MSYS* | CYGWIN*) os=windows ;;
  *) os=other ;;
esac

if [ "${PERRY_GIT_WORKAROUND:-0}" = 1 ]; then
  export GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true
fi

# Cargo fetches the git dependencies (for example zed) with the git program, not with its
# built-in libgit2. The git program uses the SSH keys and the URL rewrites (insteadOf) of the
# machine. libgit2 does not, so a machine that rewrites GitHub URLs to SSH failed the fetch.
: "${CARGO_NET_GIT_FETCH_WITH_CLI:=true}"
export CARGO_NET_GIT_FETCH_WITH_CLI

# The UI tests open many files at the same time. A login over SSH or a service often allows
# only 1024 open files, and then the tests fail with "Too many open files". Raise the soft
# limit to 65536, or to the hard limit when it is lower. Windows has no such limit.
if [ "$os" != windows ]; then
  hard=$(ulimit -Hn 2>/dev/null || echo 0)
  want=65536
  if [ "$hard" != unlimited ] && [ "$hard" -lt "$want" ] 2>/dev/null; then want=$hard; fi
  if [ "$(ulimit -Sn 2>/dev/null || echo 0)" != unlimited ] && [ "$(ulimit -Sn)" -lt "$want" ] 2>/dev/null; then
    ulimit -Sn "$want" 2>/dev/null || echo "warning: cannot raise the open file limit to $want" >&2
  fi
fi

# The steps, the results and the failed tests.
names=()
results=()
times=()
failed_tests=()
failures=0
current=""
interrupted=0
tmp=$(mktemp -d "${TMPDIR:-/tmp}/perry-check.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

# Install the tools of mise.toml, and put them on PATH for all steps. A failure is a failed step,
# and the other steps still run (they can still work with the tools of the system).
# The result of mise is in $tool_note, for the header below.
tool_note="mise is not used"
if [ "${PERRY_NO_MISE:-0}" = 1 ]; then
  tool_note="mise is off (PERRY_NO_MISE=1)"
elif [ -f "$root/mise.toml" ] && command -v mise >/dev/null 2>&1; then
  printf '\n==> mise: install the tools of mise.toml\n'
  mise_start=$SECONDS
  mise_ok=0
  # An untrusted mise.toml stops mise in a script, so trust this file first.
  if mise trust "$root/mise.toml" && mise install; then
    # `mise env` prints export lines for bash. mise writes the paths in the form that its shell
    # needs, also in Git Bash on Windows, so the script does not change them.
    if mise_env=$(mise env --shell bash) && eval "$mise_env"; then mise_ok=1; fi
  fi
  names+=("mise: install tools")
  times+=("$((SECONDS - mise_start))s")
  if [ "$mise_ok" -eq 1 ]; then
    results+=(ok)
    tool_note="mise $(mise --version 2>/dev/null | head -n 1)"
  else
    results+=(FAILED)
    failures=$((failures + 1))
    tool_note="mise failed (the steps use the tools of the system)"
  fi
fi

# tool_line <name> <version command...>: print the version, the path and the source of a tool.
tool_line() {
  local name=$1 path version src=PATH
  shift
  path=$(command -v "$name" 2>/dev/null || true)
  # A ZIG that you set is used even when zig is not on PATH.
  if [ -z "$path" ] && [ "$name" = zig ] && [ -n "${ZIG:-}" ]; then path=$ZIG; fi
  if [ -z "$path" ]; then
    printf '  %-11s %s\n' "$name" "not found"
    return
  fi
  version=$("$@" 2>/dev/null | tr -d '\r')
  # The program shellcheck prints a banner. The version is on the line "version: x.y.z".
  if [ "$name" = shellcheck ]; then
    version=$(printf '%s\n' "$version" | sed -n 's/^version: //p')
  fi
  version=$(printf '%s\n' "$version" | head -n 1)
  # mise installs a tool to <data directory>/installs/<tool>/<version>.
  case "$path" in
    */installs/* | *\\installs\\*) src=mise ;;
  esac
  if [ "$name" = zig ] && [ -n "${ZIG:-}" ]; then
    path=$ZIG
    version=$("$ZIG" version 2>/dev/null | tr -d '\r')
    src="ZIG variable"
  fi
  printf '  %-11s %-22s %s (%s)\n' "$name" "${version:-unknown}" "$path" "$src"
}

printf '\n==> Tools (%s)\n' "$tool_note"
tool_line zig zig version
tool_line node node --version
tool_line shellcheck shellcheck --version
tool_line actionlint actionlint -version
tool_line cargo cargo --version
tool_line rustup rustup --version

# Cargo locks a target directory, so sessions that share one wait for each other.
root_target=${CARGO_TARGET_DIR:-}
ui_target=${CARGO_TARGET_DIR:-}
if [ -n "${PERRY_CACHE_DIR:-}" ]; then
  cache=$PERRY_CACHE_DIR
  # Git Bash: use forward slashes, so that cargo and the shell read the same path.
  if [ "$os" = windows ] && command -v cygpath >/dev/null 2>&1; then
    cache=$(cygpath -m "$cache")
  fi
  cache=${cache%/}
  mkdir -p "$cache" || echo "warning: cannot create PERRY_CACHE_DIR $cache" >&2
  root_target=${CARGO_TARGET_DIR:-$cache/target}
  ui_target=$cache/ui-target
fi
# One shared CARGO_TARGET_DIR would make both workspaces share a directory. Keep them apart.
if [ -n "${CARGO_TARGET_DIR:-}" ] && [ -z "${PERRY_CACHE_DIR:-}" ]; then
  ui_target=$CARGO_TARGET_DIR/ui
fi

# Print a line for each step, and the failed tests. Always at most 40 lines.
print_summary() {
  local i max=14
  printf '\n==> Summary (%s)\n' "$os"
  for i in "${!names[@]}"; do
    printf '  %-9s %-34s %s\n' "${results[$i]}" "${names[$i]}" "${times[$i]}"
  done
  if [ "$interrupted" -eq 1 ]; then
    printf '  %-9s %-34s %s\n' INTERRUPT "${current:-(no step)}" "(the script stopped before the end)"
  fi
  if [ "${#failed_tests[@]}" -gt 0 ]; then
    printf 'Failed tests:\n'
    for i in "${!failed_tests[@]}"; do
      if [ "$i" -ge "$max" ]; then
        printf '  and %d more (see the log above)\n' $((${#failed_tests[@]} - max))
        break
      fi
      printf '  %s\n' "${failed_tests[$i]}"
    done
  fi
  if [ "$interrupted" -eq 1 ]; then
    printf 'Interrupted: the checks did not finish.\n'
  elif [ "$failures" -eq 0 ]; then
    printf 'All checks passed.\n'
  else
    printf '%d step(s) failed.\n' "$failures"
  fi
}

# Print the summary when the script ends, also after an interrupt.
finish() {
  local code=$?
  trap - EXIT
  print_summary
  rm -rf "$tmp"
  if { [ "$failures" -ne 0 ] || [ "$interrupted" -eq 1 ]; } && [ "$code" -eq 0 ]; then code=1; fi
  exit "$code"
}
trap finish EXIT
trap 'interrupted=1; exit 130' INT TERM

# run <name> <dir> <command...>: run one step in a directory, and record the result.
run() {
  local name=$1 dir=$2 start rc log
  shift 2
  printf '\n==> %s\n' "$name"
  log="$tmp/step.log"
  current=$name
  start=$SECONDS
  (cd "$dir" && "$@") 2>&1 | tee "$log"
  rc=${PIPESTATUS[0]}
  names+=("$name")
  times+=("$((SECONDS - start))s")
  if [ "$rc" -eq 0 ]; then
    results+=(ok)
  else
    results+=(FAILED)
    failures=$((failures + 1))
    # Test names come from the lines "test <name> ... FAILED" of the Rust test harness, and
    # from the top-level lines "not ok <n> - <name>" of the TAP output of `node --test`.
    local t
    while IFS= read -r t; do
      [ -n "$t" ] && failed_tests+=("$t ($name)")
    done < <(sed -n -e 's/\r$//' -e 's/^test \(.*\) \.\.\. FAILED$/\1/p' \
      -e 's/^not ok [0-9][0-9]* - \(.*\)$/\1/p' "$log")
  fi
}

# skip <name> <reason>: record a step that does not run.
skip() {
  printf '\n==> %s: skipped, %s\n' "$1" "$2"
  names+=("$1")
  results+=(skipped)
  times+=("($2)")
}

# fail <name> <reason>: record a step that cannot start.
fail() {
  printf '\n==> %s: FAILED, %s\n' "$1" "$2" >&2
  names+=("$1")
  results+=(FAILED)
  times+=("($2)")
  failures=$((failures + 1))
}

# with_target <dir> <command...>: run a command with CARGO_TARGET_DIR=<dir>. An empty <dir>
# leaves cargo to use its default (an empty CARGO_TARGET_DIR is not the same as an unset one).
with_target() {
  local dir=$1
  shift
  if [ -n "$dir" ]; then export CARGO_TARGET_DIR=$dir; else unset CARGO_TARGET_DIR; fi
  "$@"
}
root_cargo() { with_target "$root_target" "$@"; }
ui_cargo() { with_target "$ui_target" "$@"; }

# perry-git, perry-runner and perry-server use Unix APIs (std::os::unix). They run in Linux
# containers, so they do not build on Windows. perry-layers builds the agent directory of the
# Linux workspace container for perry-runner and perry-server, so its paths are Unix paths
# (its tests use the root /ws). Check the other crates there.
root_scope=(--workspace)
if [ "$os" = windows ]; then
  root_scope=(--workspace --exclude perry-git --exclude perry-layers --exclude perry-runner --exclude perry-server)
  printf '\n==> note: on Windows the root steps skip perry-git, perry-layers, perry-runner and perry-server (Unix only)\n'
fi

run "root: cargo fmt --check" "$root" root_cargo cargo fmt --check
run "root: cargo clippy" "$root" root_cargo \
  cargo clippy "${root_scope[@]}" --all-targets --all-features -- -D warnings
# --no-fail-fast: cargo runs all test programs after a failure, so that the summary names every
# failed test, not only the tests of the first program that failed.
run "root: cargo test" "$root" root_cargo \
  cargo test "${root_scope[@]}" --all-features --no-fail-fast
# The test of deploy/update.sh uses a fake docker. It needs no Docker.
run "deploy: update.sh test" "$root" bash deploy/tests/update.test.sh
# The test of scripts/dev/linux-deps.sh uses a fake sudo and a fake apt-get. It also checks that
# mise.toml and docker/workspace-dev/Dockerfile name the same tool versions.
run "dev: tools test" "$root" bash scripts/dev/tests/dev-tools.test.sh
# The tests of the Perry pi extension (docker/runner/pi/perry). They use fake servers on
# 127.0.0.1 and need Node 22 or later (mise.toml), which runs the TypeScript files directly.
node_major=$(node --version 2>/dev/null | tr -d '\r' | sed -n 's/^v\([0-9][0-9]*\)\..*/\1/p')
if [ -n "$node_major" ] && [ "$node_major" -ge 22 ]; then
  # TAP output on each Node version (Node 24 prints the spec form also into a pipe), so the
  # summary can name the failed tests.
  run "pi extension: node test" "$root" \
    node --test --test-reporter=tap docker/runner/pi/perry/*.test.mjs
elif [ -z "$node_major" ]; then
  fail "pi extension: node test" "Node is missing. Run 'mise install' (mise.toml)"
else
  fail "pi extension: node test" "Node 22 or later is needed, but node is version $node_major"
fi

# libghostty-vt builds with Zig 0.17. The build script of libghostty-vt-sys reads ZIG, or uses
# `zig` from PATH. Stop early with a clear message instead of a build script error.
if [ "${PERRY_SKIP_UI:-0}" = 1 ]; then
  for s in "ui: cargo fmt --check" "ui: cargo clippy" "ui: cargo test" "ui: wasm check"; do
    skip "$s" "PERRY_SKIP_UI=1"
  done
else
  zig=${ZIG:-zig}
  zig_version=$("$zig" version 2>/dev/null | tr -d '\r')
  case "$zig_version" in
    0.17.*)
      export ZIG=$zig
      run "ui: cargo fmt --check" "$root/ui" ui_cargo cargo fmt --check
      run "ui: cargo clippy" "$root/ui" ui_cargo \
        cargo clippy --all-targets -- -D warnings
      run "ui: cargo test" "$root/ui" ui_cargo cargo test --no-fail-fast
      # The wasm target comes from ui/rust-toolchain.toml. rustup installs it on the first call.
      run "ui: wasm check" "$root/ui" ui_cargo \
        cargo check -p perry-web --target wasm32-unknown-unknown
      ;;
    *)
      if [ -z "$zig_version" ]; then
        reason="Zig 0.17 is missing. Put zig on PATH or set ZIG (see ui/README.md)"
      else
        reason="Zig 0.17 is needed, but '$zig' is version $zig_version (see ui/README.md)"
      fi
      # fmt needs no Zig, so it still runs.
      run "ui: cargo fmt --check" "$root/ui" ui_cargo cargo fmt --check
      for s in "ui: cargo clippy" "ui: cargo test" "ui: wasm check"; do
        fail "$s" "$reason"
      done
      ;;
  esac
fi

if [ "$docker" = 1 ]; then
  # The branch name, with each character that a cache id does not like replaced by "-".
  # A detached HEAD has no branch name. Then the suffix is "detached".
  suffix="${PERRY_CACHE_SUFFIX:-$(git rev-parse --abbrev-ref HEAD 2>/dev/null || true)}"
  if [ -z "$suffix" ] || [ "$suffix" = HEAD ]; then suffix=detached; fi
  suffix="$(printf '%s' "$suffix" | tr -c 'A-Za-z0-9_.\n-' '-' | cut -c1-48)"
  run "docker: server image" "$root" \
    docker build --build-arg "CACHE_SUFFIX=$suffix" -f docker/server/Dockerfile -t perry-server:check .
  run "docker: workspace image" "$root" \
    docker build --build-arg "CACHE_SUFFIX=$suffix" -f docker/runner/Dockerfile -t perry-workspace:check .
fi
