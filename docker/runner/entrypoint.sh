#!/usr/bin/env bash
# Perry runner entrypoint.
# Start dockerd, wait until it works, then run perry-runner.
# The script stays as the supervisor. If one child exits, it stops the other.
set -euo pipefail

DOCKERD_TIMEOUT="${PERRY_DOCKERD_TIMEOUT:-60}"
# Total time for a clean stop, in seconds. Docker default stop time is 10s.
STOP_TIMEOUT="${PERRY_STOP_TIMEOUT:-40}"
log() { echo "perry-entrypoint: $*" >&2; }

dockerd_pid=""
runner_pid=""

# Move all processes into a child cgroup so that dockerd can manage
# the controllers (cgroup v2 "no internal processes" rule).
setup_cgroups() {
    if [ -f /sys/fs/cgroup/cgroup.controllers ] && [ -w /sys/fs/cgroup ]; then
        if ! mkdir -p /sys/fs/cgroup/init 2>/dev/null; then
            log "warning: cannot create a child cgroup, skip cgroup setup"
            return 0
        fi
        # Retry: a process can appear while the loop runs.
        local i
        for i in 1 2 3; do
            xargs -rn1 < /sys/fs/cgroup/cgroup.procs > /sys/fs/cgroup/init/cgroup.procs 2>/dev/null && break
        done || true
        sed -e 's/ *$//' -e 's/\([a-z]\+\)/+\1/g' /sys/fs/cgroup/cgroup.controllers \
            > /sys/fs/cgroup/cgroup.subtree_control 2>/dev/null \
            || log "warning: cannot enable cgroup controllers"
    fi
}

# Remove runtime files that a killed daemon leaves behind. Do not touch
# /var/lib/docker: it holds the persistent state.
clean_stale() {
    rm -f /var/run/docker.pid /var/run/docker.sock \
          /run/docker.pid /run/docker.sock \
          /run/containerd/containerd.sock /run/containerd/containerd.sock.ttrpc
    rm -rf /run/containerd/io.containerd.* 2>/dev/null || true
    rm -f /var/lib/docker/containerd/daemon/containerd.pid 2>/dev/null || true
}

# Stop the runner first, then dockerd. All children share one deadline.
# Keep it below the stop timeout of the container (docker stop -t).
stop_all() {
    local deadline=$((SECONDS + STOP_TIMEOUT)) pid
    for pid in "$runner_pid" "$dockerd_pid"; do
        [ -n "$pid" ] || continue
        kill -TERM "$pid" 2>/dev/null || true
        # The runner gets at most half of the time. dockerd gets the rest.
        local limit=$deadline
        [ "$pid" = "$runner_pid" ] && limit=$((SECONDS + STOP_TIMEOUT / 2))
        while kill -0 "$pid" 2>/dev/null && [ "$SECONDS" -lt "$limit" ]; do
            sleep 0.5
        done
        kill -KILL "$pid" 2>/dev/null || true
    done
}

on_signal() {
    log "signal received, stopping"
    stop_all
    exit 0
}
trap on_signal TERM INT

setup_cgroups
clean_stale

# The local dev registry (WI-113) uses plain HTTP. Trust it in the dockerd of this container.
dockerd_args=("$@")
if [ -n "${PERRY_DEV_REGISTRY:-}" ]; then
    log "dev registry $PERRY_DEV_REGISTRY: dockerd trusts it as an insecure registry"
    dockerd_args+=(--insecure-registry "$PERRY_DEV_REGISTRY")
fi

log "starting dockerd"
dockerd --host=unix:///var/run/docker.sock "${dockerd_args[@]}" &
dockerd_pid=$!

log "waiting for dockerd (timeout ${DOCKERD_TIMEOUT}s)"
elapsed=0
until DOCKER_HOST=unix:///var/run/docker.sock DOCKER_CONTEXT=default docker info >/dev/null 2>&1; do
    if ! kill -0 "$dockerd_pid" 2>/dev/null; then
        log "dockerd exited before it was ready"
        exit 1
    fi
    if [ "$elapsed" -ge "$DOCKERD_TIMEOUT" ]; then
        log "dockerd is not ready after ${DOCKERD_TIMEOUT}s"
        stop_all
        exit 1
    fi
    sleep 1
    elapsed=$((elapsed + 1))
done
log "dockerd is ready"

if [ "${PERRY_RUNNER_STUB:-0}" = "1" ]; then
    log "stub mode: sleep infinity"
    sleep infinity &
else
    log "starting perry-runner"
    perry-runner &
fi
runner_pid=$!

# Wait for any child to exit. Signals interrupt wait and run the trap.
status=0
wait -n "$dockerd_pid" "$runner_pid" || status=$?
log "a child process exited (status $status), stopping"
stop_all
[ "$status" -eq 0 ] && status=1
exit "$status"
