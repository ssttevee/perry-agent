#!/usr/bin/env bash
# Smoke test for the runner image. Run from any directory:
#   docker/runner/smoke-test.sh
# Needs a Docker host that allows --privileged and network access
# (to pull hello-world). Set PERRY_SKIP_BUILD=1 to skip the build.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
IMAGE="${PERRY_RUNNER_IMAGE:-perry-runner:dev}"
SUFFIX="smoke-$$"
NAME="perry-runner-$SUFFIX"
VOL_WS="perry-$SUFFIX-ws"
VOL_DOCKER="perry-$SUFFIX-docker"

cleanup() {
    docker rm -f -v "$NAME" >/dev/null 2>&1 || true
    docker volume rm -f "$VOL_WS" "$VOL_DOCKER" >/dev/null 2>&1 || true
}
trap cleanup EXIT

step() { echo "==> $*"; }

wait_ready() {
    local i
    for i in $(seq 1 90); do
        if docker exec "$NAME" docker info >/dev/null 2>&1; then return 0; fi
        sleep 1
    done
    echo "inner dockerd is not ready" >&2
    docker logs "$NAME" >&2 || true
    return 1
}

checks() {
    step "docker run hello-world (inner)"
    local out
    out="$(docker exec "$NAME" docker run --rm hello-world)"
    grep -q "Hello from Docker" <<<"$out"
    step "pi --version"
    docker exec "$NAME" pi --version
    step "docker compose version"
    docker exec "$NAME" docker compose version
    step "PI_CODING_AGENT_DIR"
    test "$(docker exec "$NAME" printenv PI_CODING_AGENT_DIR)" = "/ws/.agent"
}

if [ "${PERRY_SKIP_BUILD:-0}" != "1" ]; then
    step "build $IMAGE"
    docker build -f "$ROOT/docker/runner/Dockerfile" -t "$IMAGE" "$ROOT"
fi

step "start container"
docker run -d --privileged --name "$NAME" \
    -v "$VOL_WS":/ws -v "$VOL_DOCKER":/var/lib/docker \
    "$IMAGE" >/dev/null
wait_ready
checks

step "kill and start container (stale pid file test)"
docker kill "$NAME" >/dev/null
docker start "$NAME" >/dev/null
wait_ready
checks

step "stop container (clean shutdown)"
start=$(date +%s)
docker stop -t 60 "$NAME" >/dev/null
code=$(docker inspect -f '{{.State.ExitCode}}' "$NAME")
echo "exit code $code after $(( $(date +%s) - start ))s"
test "$code" = "0"

step "image size"
docker image inspect "$IMAGE" --format '{{.Size}} bytes'
echo "SMOKE TEST PASSED"
