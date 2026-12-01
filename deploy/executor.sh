#!/usr/bin/env bash
# Helper for executors ("Executors" in the UI) of the Perry stack.
#
#   deploy/executor.sh token [name]   make an enrollment token through the API
#   deploy/executor.sh linux [name]   start the Linux executor container (profile `executors`)
#   deploy/executor.sh macos [name]   print the commands for a native macOS executor
#   deploy/executor.sh status         show the compose service
#
# The `token` and `linux` commands need a token. Give one in PERRY_EXECUTOR_TOKEN. Or give
# the value of the session cookie of an instance admin in PERRY_SESSION, and the script
# makes a token for you. Without both, the script tells you to use Settings > Instance >
# Executors > Add executor.
#
# Settings (environment variables):
#   PERRY_GEN_DIR           directory that setup.sh made. Default: deploy/.generated
#   PERRY_EXECUTOR_TOKEN    a one-time enrollment token
#   PERRY_SESSION           the value of the `perry_session` cookie of an admin
#   PERRY_EXECUTOR_BIND_ADDR, PERRY_EXECUTOR_PORT   the host side of the private listener
# The script never prints the token or the cookie, except the token that `token` makes (on
# stdout, so that you can use it).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GEN="${PERRY_GEN_DIR:-$HERE/.generated}"
ENVF="$GEN/compose.env"
[ -f "$ENVF" ] || { echo "executor.sh: $ENVF not found. Run deploy/setup.sh first." >&2; exit 1; }

env_value() { sed -n "s/^$1=//p" "$ENVF" | tail -1; }
HOST="$(env_value PERRY_HOST)"
PORT="$(env_value PERRY_HTTPS_PORT)"
URL="https://$HOST:$PORT"
CA="$GEN/tls/ca.crt"
compose() { docker compose -f "$HERE/compose.yaml" --env-file "$ENVF" "$@"; }
# Start the Linux executor. `build` is set by the `linux` command.
compose_up() {
    if [ "${build:-}" = yes ]; then
        docker compose -f "$HERE/compose.yaml" -f "$HERE/compose.build.yaml" --env-file "$ENVF" \
            --profile executors up -d --build executor-linux
    else
        compose --profile executors up -d executor-linux
    fi
}

make_token() {
    local name="${1:-executor}"
    if [ -n "${PERRY_EXECUTOR_TOKEN:-}" ]; then
        printf '%s\n' "$PERRY_EXECUTOR_TOKEN"
        return
    fi
    if [ -z "${PERRY_SESSION:-}" ]; then
        echo "executor.sh: no token. Open Settings > Instance > Executors > Add executor, or set" >&2
        echo "PERRY_EXECUTOR_TOKEN (a token) or PERRY_SESSION (the perry_session cookie of an admin)." >&2
        exit 1
    fi
    case "$name" in
    *[!A-Za-z0-9._-]* | "")
        echo "executor.sh: the name can have only letters, digits, dot, dash and underscore." >&2
        exit 1
        ;;
    esac
    # The cookie goes to curl on stdin (a config), so that it is not in the process list.
    local body
    body="$(printf 'header = "Cookie: perry_session=%s"\n' "$PERRY_SESSION" \
        | curl -fsS -K - --cacert "$CA" \
            -H 'Content-Type: application/json' -d "{\"name\":\"$name\"}" \
            "$URL/api/v1/executors/enrollments")"
    printf '%s' "$body" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p'
}

cmd="${1:-}"
[ $# -gt 0 ] && shift
case "$cmd" in
token)
    make_token "${1:-executor}"
    ;;
linux)
    name="${1:-linux}"
    # Does the volume already have a key? Then the container needs no token.
    vol="$(env_value PERRY_PROJECT)_executor-linux-data"
    image="${PERRY_EXECUTOR_IMAGE:-$(env_value PERRY_EXECUTOR_IMAGE)}"
    image="${image:-ghcr.io/ssttevee/perry-executor:$(env_value PERRY_VERSION | grep . || echo latest)}"
    # A dev image is built from the checkout. A release image is pulled.
    build=no
    case "$image" in *:dev) build=yes;; esac
    if docker run --rm --entrypoint test -v "$vol:/data:ro" "$image" -f /data/key >/dev/null 2>&1 \
        && [ -z "${PERRY_EXECUTOR_TOKEN:-}" ] && [ -z "${PERRY_SESSION:-}" ]; then
        echo "The volume has a key. Start without a token."
        PERRY_EXECUTOR_IMAGE="$image" PERRY_EXECUTOR_TOKEN="" compose_up
    else
        PERRY_EXECUTOR_TOKEN="$(make_token "$name")" PERRY_EXECUTOR_NAME="$name" \
            PERRY_EXECUTOR_IMAGE="$image" compose_up
    fi
    echo "Started. Check: curl or Settings > Instance > Executors. Logs:"
    echo "  docker compose -f deploy/compose.yaml --env-file $ENVF --profile executors logs -f executor-linux"
    ;;
macos)
    name="${1:-mac}"
    echo "Run these commands on the Mac, from the repository root."
    echo "1. Build:"
    echo "     cargo build -p perry-executor --release"
    echo "2. Make a token (Settings > Instance > Executors > Add executor, or: deploy/executor.sh token $name)."
    echo "3. Enroll. The CA file is only for the local CA of this stack:"
    echo "     target/release/perry-executor enroll $URL --token <token> --name $name --ca-cert $CA"
    echo "4. Run:"
    echo "     target/release/perry-executor run"
    echo "To use the private listener (plain HTTP) instead of the public URL, change"
    echo "server_url in ~/.config/perry-executor/config.toml to http://<host address>:${PERRY_EXECUTOR_PORT:-7443}."
    echo "See docs/executors.md for launchd, Linux and Windows."
    ;;
status)
    compose --profile executors ps
    ;;
*)
    sed -n '2,10p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
