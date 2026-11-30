#!/bin/sh
# Perry executor entrypoint.
# Enroll once when PERRY_EXECUTOR_TOKEN is set and no key exists, then run the command
# (by default `run`). The key and the config live in $PERRY_EXECUTOR_HOME (the volume /data).
set -eu

home="${PERRY_EXECUTOR_HOME:-/data}"

if [ ! -f "$home/key" ]; then
    if [ -n "${PERRY_EXECUTOR_TOKEN:-}" ]; then
        if [ -z "${PERRY_EXECUTOR_URL:-}" ]; then
            echo "perry-executor-entrypoint: PERRY_EXECUTOR_URL is not set" >&2
            exit 2
        fi
        echo "perry-executor-entrypoint: enrolling at $PERRY_EXECUTOR_URL" >&2
        # The token comes from the environment (PERRY_EXECUTOR_TOKEN), not from the arguments.
        perry-executor enroll "$PERRY_EXECUTOR_URL"
    elif [ "${1:-run}" = run ]; then
        echo "perry-executor-entrypoint: no key and no PERRY_EXECUTOR_TOKEN. Set the token." >&2
        exit 2
    fi
fi

# PERRY_EXECUTOR_CONNECT_URL sets another server URL for `run`, for example the private
# listener of the stack (http://perry-server:7443). Enrollment still uses PERRY_EXECUTOR_URL.
if [ -n "${PERRY_EXECUTOR_CONNECT_URL:-}" ] && [ -f "$home/config.toml" ]; then
    tmp="$home/config.toml.new"
    sed "s|^server_url = .*|server_url = \"$PERRY_EXECUTOR_CONNECT_URL\"|" "$home/config.toml" > "$tmp"
    mv "$tmp" "$home/config.toml"
fi

exec perry-executor "$@"
