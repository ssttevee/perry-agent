#!/usr/bin/env bash
# Test scripts/dev/linux-deps.sh with a fake sudo and a fake apt-get, and check that the tool
# versions of mise.toml and docker/workspace-dev/Dockerfile agree. It needs no network and no root.
#
#   scripts/dev/tests/dev-tools.test.sh
set -uo pipefail

root=$(cd "$(dirname "$0")/../../.." && pwd)
script=$root/scripts/dev/linux-deps.sh
failures=0

fail() {
  echo "FAIL: $*" >&2
  failures=$((failures + 1))
}

expect_eq() { # <what> <expected> <actual>
  [ "$2" = "$3" ] || fail "$1: expected [$2], got [$3]"
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/perry-dev-tools.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
# The fake commands write their arguments to a log. The fake sudo runs the command after it.
cat >"$tmp/bin/apt-get" <<'EOF'
#!/bin/sh
echo "apt-get $*" >>"$FAKE_LOG"
EOF
cat >"$tmp/bin/sudo" <<'EOF'
#!/bin/sh
echo "sudo $*" >>"$FAKE_LOG"
exec "$@"
EOF
chmod +x "$tmp/bin/apt-get" "$tmp/bin/sudo"
export FAKE_LOG=$tmp/log

# The packages are the same in all three modes.
packages=()
while IFS= read -r name; do packages+=("$name"); done < <(bash "$script" --packages)
[ "${#packages[@]}" -gt 5 ] || fail "--packages printed too few names: ${packages[*]}"
printed=$(bash "$script")
expect_eq "print mode" \
  "sudo apt-get update && sudo apt-get install -y --no-install-recommends ${packages[*]}" "$printed"

# --install: apt-get runs twice. sudo is in front of both when the user is not root.
: >"$FAKE_LOG"
PATH="$tmp/bin:$PATH" bash "$script" --install || fail "--install failed"
prefix=""
if [ "$(id -u)" -ne 0 ]; then prefix="sudo "; fi
expected=$(printf '%sapt-get update\n%sapt-get install -y --no-install-recommends %s\n' \
  "$prefix" "$prefix" "${packages[*]}")
if [ -n "$prefix" ]; then
  # The fake sudo logs "sudo ..." and then runs the fake apt-get, which logs the same line again.
  expected=$(printf 'sudo apt-get update\napt-get update\nsudo apt-get install -y --no-install-recommends %s\napt-get install -y --no-install-recommends %s\n' \
    "${packages[*]}" "${packages[*]}")
fi
expect_eq "install log" "$expected" "$(cat "$FAKE_LOG")"

# A wrong option stops with exit code 2 and runs nothing.
: >"$FAKE_LOG"
PATH="$tmp/bin:$PATH" bash "$script" --bogus 2>/dev/null
expect_eq "exit code of a wrong option" 2 "$?"
PATH="$tmp/bin:$PATH" bash "$script" --install --packages 2>/dev/null
expect_eq "exit code of two arguments" 2 "$?"
expect_eq "a wrong option runs nothing" "" "$(cat "$FAKE_LOG")"

# mise.toml and the Dockerfile name the same versions.
toml_version() { # <key>
  sed -n "s|^\"\{0,1\}$1\"\{0,1\} = \"\(.*\)\"\$|\1|p" "$root/mise.toml"
}
dockerfile_arg() { # <name>
  sed -n "s|^ARG $1=\(.*\)\$|\1|p" "$root/docker/workspace-dev/Dockerfile"
}
expect_eq "zig version" "$(toml_version zig)" "$(dockerfile_arg ZIG_VERSION)"
expect_eq "actionlint version" "$(toml_version aqua:rhysd/actionlint)" "$(dockerfile_arg ACTIONLINT_VERSION)"
expect_eq "shellcheck version" "$(toml_version aqua:koalaman/shellcheck)" "$(dockerfile_arg SHELLCHECK_VERSION)"
expect_eq "zig version in ci.yml" "$(toml_version zig)" \
  "$(sed -n 's|^  ZIG_VERSION: "\(.*\)"$|\1|p' "$root/.github/workflows/ci.yml")"
node_major=$(toml_version node | cut -d. -f1)
base_major=$(sed -n 's|^ARG NODE_VERSION=\([0-9]*\)\..*|\1|p' "$root/docker/runner/Dockerfile")
expect_eq "node major version of the base image" "$node_major" "$base_major"

if [ "$failures" -ne 0 ]; then
  echo "$failures check(s) failed." >&2
  exit 1
fi
echo "dev-tools: all checks passed."
