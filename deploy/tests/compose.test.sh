#!/usr/bin/env bash
# Test of the modes of deploy/compose.yaml with `docker compose config` (WI-123).
# It needs the Compose plugin (2.20.3 or newer) but no Docker daemon and no network.
# Run it: bash deploy/tests/compose.test.sh
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
COMPOSE_FILE_PATH="$HERE/../compose.yaml"
if ! docker compose version >/dev/null 2>&1; then
    echo "compose.test.sh: skipped (no docker compose)"
    exit 0
fi
fail=0
pass=0
check() { # description, condition result (0 = ok)
    if [ "$2" -eq 0 ]; then pass=$((pass + 1)); else fail=$((fail + 1)); echo "FAIL: $1" >&2; fi
}
SB="$(mktemp -d)"
trap 'rm -rf "$SB"' EXIT
GEN="$SB/gen"
mkdir -p "$GEN"

# An env file. The first argument is the mode line (empty: an old file with no PERRY_MODE).
write_env() { # file mode-line [extra lines]
    {
        [ -z "$2" ] || echo "$2"
        echo "PERRY_HOST=perry.test"
        echo "PERRY_AUTH_HOST=auth.perry.test"
        echo "PERRY_APPS_DOMAIN=apps.perry.test"
        echo "PERRY_HTTPS_PORT=8443"
        echo "PERRY_PUBLIC_URL=https://perry.test"
        echo "PERRY_GEN_DIR=$GEN"
        shift 2
        for l in "$@"; do echo "$l"; done
    } > "$1"
}
# The rendered configuration: the services of the stack (the profile executors is on).
render() { # env file, extra arguments for compose
    local env="$1"; shift
    docker compose -f "$COMPOSE_FILE_PATH" --env-file "$env" "$@" --profile executors config 2>&1
}
services() { render "$@" | sed -n '/^services:/,/^[a-z]/p' | sed -n 's/^  \([a-z-]*\):$/\1/p' | sort | tr '\n' ' '; }

# `--profile` on the command line replaces COMPOSE_PROFILES, so the dev cases pass --profile dev.
# --- An old compose.env (no PERRY_MODE) is bundled ---
write_env "$SB/old.env" ""
check "old env: services" "$([ "$(services "$SB/old.env")" = "authelia caddy executor-linux perry-server " ]; echo $?)"
out="$(render "$SB/old.env")"
check "old env: server depends on authelia and caddy" "$(echo "$out" | grep -q 'authelia:' ; echo $?)"
check "old env: CA mount" "$(echo "$out" | grep -q 'target: /etc/perry/ca.crt'; echo $?)"
check "old env: no HTTP port of the server" "$(echo "$out" | grep -q 'target: 8080'; [ $? -ne 0 ]; echo $?)"
write_env "$SB/olddev.env" "" "COMPOSE_PROFILES=dev"
check "old env with the dev profile: services" "$([ "$(services "$SB/olddev.env" --profile dev)" = "authelia caddy executor-linux perry-server registry " ]; echo $?)"
write_env "$SB/bundled.env" "PERRY_MODE=bundled"
check "bundled: services" "$([ "$(services "$SB/bundled.env")" = "authelia caddy executor-linux perry-server " ]; echo $?)"

# --- external-auth ---
write_env "$SB/exa.env" "PERRY_MODE=external-auth"
check "external-auth: services" "$([ "$(services "$SB/exa.env")" = "caddy executor-linux perry-server " ]; echo $?)"
out="$(render "$SB/exa.env")"
check "external-auth: auth-ca mount" "$(echo "$out" | grep -q 'target: /etc/perry/auth-ca'; echo $?)"
check "external-auth: no bundled CA mount in the server" "$(echo "$out" | sed -n '/^  perry-server:/,/^  [a-z]/p' | grep -q 'target: /etc/perry/ca.crt'; [ $? -ne 0 ]; echo $?)"
check "external-auth: the executor has the local CA" "$(echo "$out" | sed -n '/^  executor-linux:/,/^[a-z]/p' | grep -q 'PERRY_EXECUTOR_CA_CERT: /etc/perry/ca.crt'; echo $?)"

# --- external ---
write_env "$SB/ext.env" "PERRY_MODE=external" "PERRY_HTTP_BIND_ADDR=192.0.2.10" "PERRY_HTTP_PORT=18080"
check "external: services" "$([ "$(services "$SB/ext.env")" = "executor-linux perry-server " ]; echo $?)"
out="$(render "$SB/ext.env")"
check "external: no authelia" "$(echo "$out" | grep -q 'authelia'; [ $? -ne 0 ]; echo $?)"
check "external: no caddy" "$(echo "$out" | grep -qi 'caddy'; [ $? -ne 0 ]; echo $?)"
check "external: HTTP port published" "$(echo "$out" | grep -q 'host_ip: 192.0.2.10'; echo $?)"
check "external: HTTP port number" "$(echo "$out" | grep -q 'published: "18080"'; echo $?)"
check "external: no ca.crt mount" "$(echo "$out" | grep -q '/etc/perry/ca.crt'; [ $? -ne 0 ]; echo $?)"
check "external: the executor has no CA setting" "$(echo "$out" | grep -q 'PERRY_EXECUTOR_CA_CERT'; [ $? -ne 0 ]; echo $?)"
check "external: the executor uses the public URL" "$(echo "$out" | grep -q 'PERRY_EXECUTOR_URL: https://perry.test$'; echo $?)"
check "external: the executor connects to the private listener" "$(echo "$out" | grep -q 'PERRY_EXECUTOR_CONNECT_URL: http://perry-server:7443'; echo $?)"
write_env "$SB/extdev.env" "PERRY_MODE=external" "COMPOSE_PROFILES=dev"
check "external with the dev profile: services" "$([ "$(services "$SB/extdev.env" --profile dev)" = "executor-linux perry-server registry " ]; echo $?)"
out="$(render "$SB/extdev.env")"
check "external: default bind address" "$(echo "$out" | grep -q 'host_ip: 127.0.0.1'; echo $?)"
check "external: default HTTP port" "$(echo "$out" | grep -q 'published: "8080"'; echo $?)"

# --- the build overlay works in each mode ---
for m in bundled external-auth external; do
    write_env "$SB/b-$m.env" "PERRY_MODE=$m"
    out="$(docker compose -f "$COMPOSE_FILE_PATH" -f "$HERE/../compose.build.yaml" --env-file "$SB/b-$m.env" --profile executors config 2>&1)"
    check "build overlay ($m): server build" "$(echo "$out" | grep -q 'dockerfile: docker/server/Dockerfile'; echo $?)"
    check "build overlay ($m): executor build" "$(echo "$out" | grep -q 'dockerfile: docker/executor/Dockerfile'; echo $?)"
done

echo "compose.test.sh: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
