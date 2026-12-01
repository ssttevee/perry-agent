#!/usr/bin/env bash
# End-to-end test of the Perry stack (WI-020).
#
#   deploy/e2e.sh
#
# What it does:
#   1. Builds a server image, a workspace image and a test workspace image (workspace + fake pi).
#   2. Makes keys and config in a scratch directory (deploy/setup.sh).
#   3. Starts the stack with docker compose (perry-server, Authelia, Caddy).
#   4. Signs in as alice through Authelia (scripted HTTP flow).
#   5. Creates a workspace (the server starts a workspace container), a project, a session
#      with the fake pi, and sends a prompt.
#   6. Reads the events over the client WebSocket and the entries over the REST API.
#   7. Writes one workspace config file and checks `x-perry-sync: ok`.
#   8. Starts a small HTTP server in the workspace and opens it through the proxy host.
#   9. Removes everything that it made (containers, volumes, network, images) and
#      checks that nothing is left.
#
# It needs Docker, curl, openssl, python3 and network access (image pulls, crates).
# It does not edit /etc/hosts. It uses `curl --resolve` for the host names.
#
# Environment variables:
#   PERRY_E2E_PORT         HTTPS port on 127.0.0.1. Default: first free port from 18443.
#   PERRY_E2E_DOMAIN       main host name. Default: perry.localhost
#   PERRY_E2E_RUNNER_BASE  existing workspace image to use as the base (for example
#                          perry-workspace:dev). Default: build docker/runner from this checkout.
#   PERRY_E2E_KEEP=1       do not clean up (debug). Run the cleanup by hand later.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SUF="e2e$$"
DOMAIN="${PERRY_E2E_DOMAIN:-perry.localhost}"
PROJECT="perry-$SUF"
NET="perry-$SUF-net"
WORK="$ROOT/deploy/.e2e-$SUF"
GEN="$WORK/gen"
SERVER_IMG="perry-$SUF-server:test"
RUNNER_BASE_IMG="${PERRY_E2E_RUNNER_BASE:-}"
BUILT_BASE=0
if [ -z "$RUNNER_BASE_IMG" ]; then RUNNER_BASE_IMG="perry-$SUF-runner-base:test"; BUILT_BASE=1; fi
RUNNER_IMG="perry-$SUF-runner:test"
COMPOSE=(docker compose -p "$PROJECT" -f "$ROOT/deploy/compose.yaml" --env-file "$GEN/compose.env")

MAIN_HOST="$DOMAIN"
AUTH_HOST="auth.$DOMAIN"
APPS_DOMAIN="apps.$DOMAIN"

pick_port() {
    local p
    if [ -n "${PERRY_E2E_PORT:-}" ]; then echo "$PERRY_E2E_PORT"; return; fi
    for p in $(seq 18443 18543); do
        if ! (exec 3<>"/dev/tcp/127.0.0.1/$p") 2>/dev/null; then echo "$p"; return; fi
    done
    echo "no free port" >&2; exit 1
}
PORT="$(pick_port)"
# The private executor listener needs a free host port too (another stack can use 7443).
EXEC_PORT=""
for p in $(seq 18743 18843); do
    if ! (exec 3<>"/dev/tcp/127.0.0.1/$p") 2>/dev/null; then EXEC_PORT="$p"; break; fi
done
[ -n "$EXEC_PORT" ] || { echo "no free port for the executor listener" >&2; exit 1; }
BASE_URL="https://$MAIN_HOST:$PORT"
AUTH_URL="https://$AUTH_HOST:$PORT"

# ---- Helpers ----
T0=$SECONDS
STEP_T=$SECONDS
TIMINGS=()
step() {
    local now=$SECONDS
    if [ "${CUR_STEP:-}" != "" ]; then TIMINGS+=("$((now - STEP_T))s  $CUR_STEP"); fi
    CUR_STEP="$*"; STEP_T=$now
    echo "==> $*"
}
fail() { echo "FAIL: $*" >&2; exit 1; }
check() { # description command...
    local d="$1"; shift
    if "$@"; then echo "    ok: $d"; else fail "$d"; fi
}

JAR="$WORK/cookies.txt"
BODY="$WORK/body"
HDRS="$WORK/headers"
STATUS=""
# curl with the CA of the stack and local name resolution (no /etc/hosts change).
CURL_BASE=(curl -sS --max-time 60 --cacert "$GEN/tls/ca.crt"
    --resolve "$MAIN_HOST:$PORT:127.0.0.1" --resolve "$AUTH_HOST:$PORT:127.0.0.1")

# Result of a request: $STATUS, $HDRS, $BODY. Usage: http METHOD PATH [JSON]
http() {
    local method="$1" path="$2" data="${3:-}"
    local args=("${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -X "$method" -D "$HDRS" -o "$BODY"
        -w '%{http_code}' -H "Origin: $BASE_URL")
    if [ -n "$data" ]; then args+=(-H 'Content-Type: application/json' --data-binary "$data"); fi
    STATUS="$("${args[@]}" "$BASE_URL/api/v1$path")" || fail "curl failed: $method $path"
}
expect() { # status
    [ "$STATUS" = "$1" ] || { echo "response: $(head -c 400 "$BODY")" >&2; fail "expected HTTP $1, got $STATUS"; }
}
jget() { python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); print(eval(sys.argv[2], {"d": d}))' "$BODY" "$1"; }
header() { # name -> value of a response header (case-insensitive)
    tr -d '\r' < "$HDRS" | awk -v n="$(echo "$1" | tr 'A-Z' 'a-z')" -F': ' 'tolower($1)==n {print $2}' | tail -1
}

WS_IDS=()
NET_OWNED=0
cleanup() {
    local code=$?
    trap - EXIT INT TERM
    if [ "${PERRY_E2E_KEEP:-0}" = "1" ]; then
        echo "PERRY_E2E_KEEP=1: stack kept. Project $PROJECT, network $NET, directory $WORK"
        exit "$code"
    fi
    echo "==> clean up"
    set +e
    if [ -f "$GEN/compose.env" ]; then
        # Delete the workspaces through the API (this tests the delete path). The result is not
        # a test condition. The sweep below removes what is left.
        local id
        for id in "${WS_IDS[@]:-}"; do
            [ -n "$id" ] || continue
            ( http DELETE "/workspaces/$id" ) >/dev/null 2>&1 || true
        done
        # Sweep: workspace containers on the network of this run, and volumes of their workspaces.
        local c
        # Only when this run made the network (NET_OWNED), so a name clash cannot hit another stack.
        for c in $([ "$NET_OWNED" = "1" ] && docker ps -aq --filter "network=$NET" --filter label=perry.workspace); do
            id="$(docker inspect -f '{{index .Config.Labels "perry.workspace"}}' "$c" 2>/dev/null)"
            [ -n "$id" ] && WS_IDS+=("$id")
            docker rm -f -v "$c" >/dev/null 2>&1
        done
        for id in "${WS_IDS[@]:-}"; do
            [ -n "$id" ] || continue
            docker rm -f -v "perry-ws-$id" >/dev/null 2>&1
            docker volume rm -f "perry-ws-$id-data" "perry-ws-$id-docker" >/dev/null 2>&1
        done
        "${COMPOSE[@]}" down -v --remove-orphans >/dev/null 2>&1
    fi
    if [ "$NET_OWNED" = "1" ]; then docker network rm "$NET" >/dev/null 2>&1; fi
    docker rmi -f "$SERVER_IMG" "$RUNNER_IMG" >/dev/null 2>&1
    if [ "$BUILT_BASE" = "1" ]; then docker rmi -f "$RUNNER_BASE_IMG" >/dev/null 2>&1; fi
    rm -rf "$WORK"
    # Leak check.
    local leaks=""
    leaks+="$(docker ps -a --format '{{.Names}}' | grep -E "perry-$SUF|^$PROJECT-" || true)"
    leaks+="$(docker ps -aq --filter "network=$NET" || true)"
    leaks+="$(docker volume ls -q | grep -E "perry-$SUF|^$PROJECT" || true)"
    for id in "${WS_IDS[@]:-}"; do
        [ -n "$id" ] || continue
        leaks+="$(docker volume ls -q --filter "label=perry.workspace=$id")"
        leaks+="$(docker ps -aq --filter "name=^perry-ws-$id\$")"
        leaks+="$(docker volume ls -q --filter "name=^perry-ws-$id-")"
    done
    leaks+="$(docker network ls --format '{{.Name}}' | grep -E "perry-$SUF" || true)"
    leaks+="$(docker images --format '{{.Repository}}:{{.Tag}}' | grep -E "perry-$SUF" || true)"
    if [ -n "$leaks" ]; then
        echo "LEAK: $leaks" >&2
        [ "$code" -eq 0 ] && code=1
    else
        echo "    ok: no containers, volumes, networks or images are left"
    fi
    if [ "$code" -eq 0 ]; then
        echo "E2E PASSED in $((SECONDS - T0))s"
    else
        echo "E2E FAILED (exit $code) after $((SECONDS - T0))s" >&2
    fi
    exit "$code"
}
# A signal ends the script with a non-zero status. The EXIT trap runs the clean-up.
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

for tool in docker curl openssl python3; do
    command -v "$tool" >/dev/null || fail "$tool is needed"
done
if docker network inspect "$NET" >/dev/null 2>&1; then fail "the network $NET exists already"; fi
mkdir -p "$WORK"
echo "run $SUF: project $PROJECT, network $NET, URL $BASE_URL"

# ---- 1. Images ----
step "build images"
if [ "$BUILT_BASE" = "1" ]; then
    docker build -q -f "$ROOT/docker/runner/Dockerfile" -t "$RUNNER_BASE_IMG" "$ROOT" >/dev/null
fi
docker build -q -f "$ROOT/deploy/e2e/Dockerfile.runner" --build-arg "RUNNER_BASE=$RUNNER_BASE_IMG" \
    -t "$RUNNER_IMG" "$ROOT" >/dev/null
# The server trusts the test CA through `auth.ca_file` (made by deploy/setup.sh).
docker build -q -f "$ROOT/docker/server/Dockerfile" -t "$SERVER_IMG" "$ROOT" >/dev/null

# ---- 2. Config ----
step "make keys and config"
PERRY_GEN_DIR="$GEN" PERRY_DOMAIN="$DOMAIN" PERRY_HTTPS_PORT="$PORT" PERRY_NETWORK="$NET" \
    PERRY_EXECUTOR_PORT="$EXEC_PORT" \
    PERRY_PROJECT="$PROJECT" PERRY_WORKSPACE_IMAGE="$RUNNER_IMG" PERRY_SERVER_IMAGE="$SERVER_IMG" \
    "$ROOT/deploy/setup.sh"
ALICE_PW="$(awk '$1=="alice"{print $2}' "$GEN/passwords.txt")"
BOB_PW="$(awk '$1=="bob"{print $2}' "$GEN/passwords.txt")"

# ---- 3. Start ----
step "start the stack"
NET_OWNED=1   # compose makes the network now. The clean-up may remove it.
"${COMPOSE[@]}" up -d --wait --wait-timeout 180
check "Authelia metadata through Caddy" \
    "${CURL_BASE[@]}" -fo /dev/null "$AUTH_URL/.well-known/openid-configuration"

# ---- 4. Sign in ----
step "sign in through Authelia (scripted)"
http GET /me
check "anonymous request is refused (401)" test "$STATUS" = "401"
# A browser (Accept: text/html) without a session goes to the login. The grant route of the
# proxy is the main case. It must return to the grant route after the login.
GRANT_PATH="/api/v1/proxy/authorize?host=3000--e2e.$APPS_DOMAIN:$PORT&return=/&bind=x"
code="$("${CURL_BASE[@]}" -D "$HDRS" -o /dev/null -w '%{http_code}' -H 'Accept: text/html' \
    "$BASE_URL$GRANT_PATH")"
check "a browser without a session is redirected to the login (got $code)" test "$code" = "302"
check "the redirect goes to the login route" \
    test "$(header location | cut -d= -f1-2)" = "/api/v1/auth/login?client=web&redirect"
check "the login redirect returns to the grant route" \
    test "$(python3 -I -c 'import sys,urllib.parse as u; q=u.parse_qs(u.urlparse(sys.argv[1]).query); print(q["redirect"][0])' "$(header location)")" = "$GRANT_PATH"
code="$("${CURL_BASE[@]}" -D "$HDRS" -o "$BODY" -w '%{http_code}' -H 'Accept: application/json' \
    "$BASE_URL$GRANT_PATH")"
check "an API client gets a JSON 401 on the grant route (got $code)" test "$code" = "401"
check "the 401 body is JSON" test "$(jget 'd["code"]')" = "unauthorized"
: > "$JAR"
# a. Perry starts the login and redirects to Authelia.
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -D "$HDRS" -o /dev/null "$BASE_URL/api/v1/auth/login?client=web&redirect=/"
authz="$(header location)"
case "$authz" in "$AUTH_URL/api/oidc/authorization?"*) ;; *) fail "unexpected login redirect: $authz";; esac
# b. Authelia has no session. It redirects to its portal with a flow id.
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -D "$HDRS" -o /dev/null "$authz"
portal="$(header location)"
flow_id="$(printf '%s' "$portal" | sed -n 's/.*flow_id=\([^&]*\).*/\1/p')"
[ -n "$flow_id" ] || fail "no flow_id in: $portal"
# c. First factor (the same call that the Authelia web page makes).
body="$(python3 -I -c 'import json,sys; print(json.dumps({"username":"alice","password":sys.argv[1],"keepMeLoggedIn":False,"flowID":sys.argv[2],"flow":"openid_connect"}))' "$ALICE_PW" "$flow_id")"
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -o "$BODY" -H 'Content-Type: application/json' --data-binary "$body" "$AUTH_URL/api/firstfactor"
next="$(jget 'd["data"]["redirect"]')"
# d. Continue the authorization. The consent mode is implicit, so the redirects end at
#    the Perry callback. Perry sets the session cookie.
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -L -o /dev/null "$next" || true
check "Perry session cookie is set" grep -q "perry_session" "$JAR"
http GET /me
expect 200
check "/me is alice and an admin" test "$(jget 'd["user"]["is_admin"] if "user" in d else d.get("is_admin")')" = "True"
echo "    me: $(head -c 300 "$BODY")"

# ---- 5. Workspace ----
step "create a workspace (the server starts a workspace container)"
http POST /workspaces '{"slug":"e2e","name":"E2E workspace"}'
expect 201
WS_ID="$(jget 'd["id"]')"; WS_SLUG="$(jget 'd["slug"]')"
WS_IDS+=("$WS_ID")
echo "    workspace $WS_ID"
running=""
for _ in $(seq 1 180); do
    http GET "/workspaces/$WS_ID"; expect 200
    state="$(jget 'd["runner_state"]')"
    if [ "$state" = "running" ]; then running=1; break; fi
    [ "$state" = "error" ] && fail "the workspace container went to the error state"
    sleep 1
done
[ -n "$running" ] || fail "the workspace container did not reach running (state: $state)"
CONTAINER="$(docker ps --filter "label=perry.workspace=$WS_ID" --format '{{.Names}}' | head -1)"
[ -n "$CONTAINER" ] || fail "no workspace container has the label perry.workspace=$WS_ID"
docker inspect -f '{{json .NetworkSettings.Networks}}' "$CONTAINER" | grep -q "\"$NET\"" \
    || fail "the workspace container is not on $NET"
echo "    ok: workspace container $CONTAINER is on $NET"

step "create a project (git init)"
http POST "/workspaces/$WS_ID/projects" '{"slug":"app","name":"App"}'
expect 201
PROJECT_ID="$(jget 'd["id"]')"
check "project directory is a git repo in the workspace container" \
    docker exec "$CONTAINER" git -C "$(jget 'd["path"]')" rev-parse --git-dir

# ---- 6. Session with the fake pi ----
step "start a session with the fake pi and send a prompt"
http POST "/projects/$PROJECT_ID/sessions" '{"mode":"checkout","title":"e2e"}'
expect 201
SESSION_ID="$(jget 'd["session"]["id"] if "session" in d else d["id"]')"
echo "    session $SESSION_ID"
http POST "/sessions/$SESSION_ID/prompt" '{"text":"hello from e2e","behavior":"prompt"}'
case "$STATUS" in 200|202|204) ;; *) expect 202;; esac

step "read the events over the WebSocket"
cookie="perry_session=$(awk '$6=="perry_session"{print $7}' "$JAR" | tail -1)"
docker run --rm --network "$NET" --entrypoint node \
    -e PROBE_URL="wss://$MAIN_HOST:$PORT/api/v1/ws" -e PROBE_COOKIE="$cookie" \
    -e PROBE_ORIGIN="$BASE_URL" -e PROBE_SESSION="$SESSION_ID" -e NODE_EXTRA_CA_CERTS=/ca.crt \
    -v "$GEN/tls/ca.crt:/ca.crt:ro" -v "$ROOT/deploy/e2e/ws-probe.mjs:/probe.mjs:ro" \
    "$RUNNER_IMG" /probe.mjs

step "read the entries over the REST API"
http GET "/sessions/$SESSION_ID/entries"
expect 200
check "entries answer has an entries array" test "$(jget 'type(d["entries"]).__name__')" = "list"
echo "    entries: $(head -c 200 "$BODY")"

# ---- 7. Config push ----
step "write a workspace config file and check x-perry-sync"
http PUT "/workspaces/$WS_ID/config/files/AGENTS.md" '{"content":"# E2E rules\nBe brief.\n"}'
case "$STATUS" in 200|201|204) ;; *) expect 200;; esac
check "x-perry-sync is ok" test "$(header x-perry-sync)" = "ok"
check "the file is in the workspace container" docker exec "$CONTAINER" grep -q "E2E rules" /ws/.config/workspace/AGENTS.md

# ---- 8. Proxy ----
step "open a dev server of the workspace through the proxy host"
docker exec "$CONTAINER" sh -c 'mkdir -p /tmp/www && echo perry-e2e-proxy-ok > /tmp/www/index.html'
docker exec -d "$CONTAINER" sh -c 'cd /tmp/www && exec python3 -m http.server 3000 --bind 0.0.0.0'
PROXY_HOST="3000--$WS_SLUG.$APPS_DOMAIN:$PORT"
PROXY_CURL=("${CURL_BASE[@]}" --resolve "3000--$WS_SLUG.$APPS_DOMAIN:$PORT:127.0.0.1")
got=""
for _ in $(seq 1 20); do
    # The first request follows the grant redirects: proxy host -> main host -> proxy host.
    out="$("${PROXY_CURL[@]}" -b "$JAR" -c "$JAR" -L "https://$PROXY_HOST/" 2>/dev/null || true)"
    if [ "$out" = "perry-e2e-proxy-ok" ]; then got=1; break; fi
    sleep 1
done
[ -n "$got" ] || fail "the proxy did not serve the dev server (last answer: $(printf '%s' "$out" | head -c 200))"
echo "    ok: proxy served the dev server"
# A request with no cookie must not get content.
code="$("${PROXY_CURL[@]}" -o /dev/null -w '%{http_code}' "https://$PROXY_HOST/" || true)"
check "a request with no cookie is redirected, not served (got $code)" test "$code" = "302"

# ---- 9. A second user has no access ----
step "a second user cannot see the workspace"
mv "$JAR" "$JAR.alice"; : > "$JAR"
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -D "$HDRS" -o /dev/null "$BASE_URL/api/v1/auth/login?client=web&redirect=/"
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -D "$HDRS" -o /dev/null "$(header location)"
flow_id="$(header location | sed -n 's/.*flow_id=\([^&]*\).*/\1/p')"
body="$(python3 -I -c 'import json,sys; print(json.dumps({"username":"bob","password":sys.argv[1],"keepMeLoggedIn":False,"flowID":sys.argv[2],"flow":"openid_connect"}))' "$BOB_PW" "$flow_id")"
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -o "$BODY" -H 'Content-Type: application/json' --data-binary "$body" "$AUTH_URL/api/firstfactor"
"${CURL_BASE[@]}" -b "$JAR" -c "$JAR" -L -o /dev/null "$(jget 'd["data"]["redirect"]')" || true
http GET "/workspaces/$WS_ID"
check "bob gets 403 or 404 for alice's workspace (got $STATUS)" test "$STATUS" = "403" -o "$STATUS" = "404"
mv "$JAR.alice" "$JAR"

step "recreate the workspace container (admin operation)"
OLD_CID="$(docker inspect -f '{{.Id}}' "$CONTAINER")"
http POST "/workspaces/$WS_ID/recreate" '{}'
expect 200
NEW_CID="$(docker inspect -f '{{.Id}}' "$CONTAINER")"
check "the workspace container is a new container" test "$OLD_CID" != "$NEW_CID"
running=""
for _ in $(seq 1 120); do
    http GET "/workspaces/$WS_ID"; expect 200
    if [ "$(jget 'd["runner_state"]')" = "running" ]; then running=1; break; fi
    sleep 1
done
[ -n "$running" ] || fail "the workspace container is not running after recreate"
check "the data volume kept the config file" \
    docker exec "$CONTAINER" grep -q "E2E rules" /ws/.config/workspace/AGENTS.md

step "delete the workspace through the API"
http DELETE "/workspaces/$WS_ID"
case "$STATUS" in 200|204) ;; *) expect 204;; esac
check "workspace container is gone" test -z "$(docker ps -aq --filter "label=perry.workspace=$WS_ID")"
check "volumes are gone" test -z "$(docker volume ls -q --filter "label=perry.workspace=$WS_ID")"
WS_IDS=()

CUR_STEP_LAST="$CUR_STEP"; TIMINGS+=("$((SECONDS - STEP_T))s  $CUR_STEP_LAST")
echo "---- timings ----"
printf '%s\n' "${TIMINGS[@]}"
echo "-----------------"
