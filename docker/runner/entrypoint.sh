#!/usr/bin/env bash
# Perry runner entrypoint.
# Start dockerd, wait until it works, then run perry-runner.
# The script stays as the supervisor. If one child exits, it stops the other.
set -euo pipefail

DOCKERD_TIMEOUT="${PERRY_DOCKERD_TIMEOUT:-60}"
STOP_TIMEOUT=30
log() { echo "perry-entrypoint: $*" >&2; }

dockerd_pid=""
runner_pid=""
stopping=0

# Move all processes into a child cgroup so that dockerd can manage
# the controllers (cgroup v2 "no internal processes" rule).
setup_cgroups() {
    if [ -f /sys/fs/cgroup/cgroup.controllers ] && [ -w /sys/fs/cgroup ]; then
        mkdir -p /sys/fs/cgroup/init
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

stop_all() {
    stopping=1
    local pid
    for pid in "$runner_pid" "$dockerd_pid"; do
        [ -n "$pid" ] && kill -TERM "$pid" 2>/dev/null || true
        # Wait for this child before the next one (runner first, then dockerd).
        if [ -n "$pid" ]; then
            local n=0
            while kill -0 "$pid" 2>/dev/null && [ "$n" -lt "$STOP_TIMEOUT" ]; do
                sleep 1; n=$((n + 1))
            done
            kill -KILL "$pid" 2>/dev/null || true
        fi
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

log "starting dockerd"
dockerd --host=unix:///var/run/docker.sock "$@" &
dockerd_pid=$!

log "waiting for dockerd (timeout ${DOCKERD_TIMEOUT}s)"
elapsed=0
until docker info >/dev/null 2>&1; do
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
