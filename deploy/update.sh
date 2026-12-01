#!/bin/sh
# Swap the Perry server to new images, check it, and roll back when it fails (design v8
# section 7, WI-114).
#
#   sh deploy/update.sh <update id>            run the update
#   sh deploy/update.sh --resume <update id>   continue an update that stopped in the middle
#
# The server starts this script in a one-shot container (the image docker:<version>-cli). The
# container mounts the Docker socket and the deploy directory at the same path as on the
# host, so that Compose resolves the relative paths of compose.yaml. The script is POSIX sh:
# it runs in busybox sh (Alpine) and in the sh of macOS and Linux.
#
# The server writes <update dir>/<id>.params before it starts this script. It has the
# images, the paths and the names. The update dir is PERRY_UPDATE_DIR, or
# <deploy dir>/.generated/update. The script writes these files in it:
#
#   <id>.state     the last step that finished: new, env_written, swapped, healthy,
#                  rolling_back, done, rolled_back or failed
#   <id>.env.prev  the compose.env from before the update. It is made once and never
#                  overwritten.
#   <id>.reason    why the rollback runs
#   <id>.log       the log
#   <id>.result    the result. The first line is done, rolled_back or failed. The next lines
#                  are the reason. The script writes it last. A run that finds it does nothing.
#
# Each step writes its state first, and each step is safe to run again, so --resume can
# complete the work or roll back.
#
# Steps:
#   1. Write the new PERRY_SERVER_IMAGE and PERRY_EXECUTOR_IMAGE in compose.env.
#   2. docker compose up -d perry-server.
#   3. Wait until the server container runs with the new image and answers (two checks in a
#      row). The limit is PERRY_UPDATE_TIMEOUT seconds (default 120).
#   4. If the Linux executor runs, start it again with the new image.
#   5. On a failure in 2 or 3: stop the server, put back compose.env and the database copy,
#      start the old server, and check it.
#
# Settings for tests: PERRY_UPDATE_POLL (seconds between two checks, default 2).
# The script needs: docker (with Compose), and wget or curl.

usage() {
    echo "usage: update.sh [--resume] <update id>" >&2
    exit 2
}

resume=0
if [ "${1:-}" = "--resume" ]; then
    resume=1
    shift
fi
ID="${1:-}"
[ -n "$ID" ] || usage
case "$ID" in
    *[!A-Za-z0-9_-]*) echo "update.sh: the update id is not valid" >&2; exit 2;;
esac

HERE="$(cd "$(dirname "$0")" && pwd)"
UPDATE_DIR="${PERRY_UPDATE_DIR:-$HERE/.generated/update}"
PARAMS="$UPDATE_DIR/$ID.params"
if [ ! -f "$PARAMS" ]; then
    echo "update.sh: $PARAMS does not exist" >&2
    exit 2
fi
# The parameters are KEY='value' lines that the server wrote.
# shellcheck disable=SC1090
. "$PARAMS"
UPDATE_DIR="$PERRY_UPDATE_DIR"

STATE_FILE="$UPDATE_DIR/$ID.state"
RESULT_FILE="$UPDATE_DIR/$ID.result"
PREV_FILE="$UPDATE_DIR/$ID.env.prev"
REASON_FILE="$UPDATE_DIR/$ID.reason"
LOG_FILE="$UPDATE_DIR/$ID.log"
TIMEOUT="${PERRY_UPDATE_TIMEOUT:-120}"
POLL="${PERRY_UPDATE_POLL:-2}"

log() {
    printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >> "$LOG_FILE"
    printf 'update %s: %s\n' "$ID" "$*"
}

# Write a file in one step: a temporary file, then a move.
write_file() {
    printf '%s\n' "$2" > "$1.tmp" && mv "$1.tmp" "$1"
}

set_state() {
    write_file "$STATE_FILE" "$1"
    log "state: $1"
}

get_state() {
    if [ -f "$STATE_FILE" ]; then cat "$STATE_FILE"; else echo new; fi
}

# The result is the last file. The first argument is done, rolled_back or failed.
write_result() {
    printf '%s\n%s\n' "$1" "$2" > "$RESULT_FILE.tmp" && mv "$RESULT_FILE.tmp" "$RESULT_FILE"
}

compose() {
    docker compose -p "$PERRY_UPDATE_PROJECT" -f "$PERRY_UPDATE_COMPOSE_FILE" \
        --env-file "$PERRY_UPDATE_ENV_FILE" "$@"
}

# Run a command and put its output in the log.
logged() {
    "$@" >> "$LOG_FILE" 2>&1
}

# Set KEY=value in a file of KEY=value lines. The file keeps its mode.
set_env() {
    _tmp="$1.update.$$"
    grep -v "^$2=" "$1" > "$_tmp"
    printf '%s=%s\n' "$2" "$3" >> "$_tmp"
    cat "$_tmp" > "$1"
    rm -f "$_tmp"
}

fetch() {
    if command -v wget > /dev/null 2>&1; then
        wget -q -T 3 -O /dev/null "$1"
    else
        curl -fsS -m 3 -o /dev/null "$1"
    fi
}

# Wait until the server container runs the image $1 and answers. Two checks in a row.
wait_healthy() {
    _tries=$((TIMEOUT / POLL))
    [ "$_tries" -ge 1 ] || _tries=1
    _ok=0
    _i=0
    while [ "$_i" -lt "$_tries" ]; do
        _i=$((_i + 1))
        _cid="$(compose ps -q perry-server 2> /dev/null | head -n 1)"
        if [ -n "$_cid" ]; then
            _run="$(docker inspect -f '{{.State.Running}} {{.State.Restarting}}' "$_cid" 2> /dev/null)"
            _img="$(docker inspect -f '{{.Config.Image}}' "$_cid" 2> /dev/null)"
            if [ "$_run" = "true false" ] && [ "$_img" = "$1" ] && fetch "$PERRY_UPDATE_HEALTH_URL"; then
                _ok=$((_ok + 1))
                if [ "$_ok" -ge 2 ]; then
                    return 0
                fi
            else
                _ok=0
            fi
        fi
        sleep "$POLL"
    done
    return 1
}

# True when the server container runs.
server_runs() {
    _sid="$(compose ps -q perry-server 2> /dev/null | head -n 1)"
    [ -n "$_sid" ] && [ "$(docker inspect -f '{{.State.Running}}' "$_sid" 2> /dev/null)" = "true" ]
}

# True when the Linux executor container runs.
executor_runs() {
    _eid="$(compose --profile executors ps -q executor-linux 2> /dev/null | head -n 1)"
    [ -n "$_eid" ] && [ "$(docker inspect -f '{{.State.Running}}' "$_eid" 2> /dev/null)" = "true" ]
}

# The Linux executor of the stack gets the image of compose.env (new or old). It is not
# started when it was stopped. A failure here does not fail the update.
refresh_executor() {
    if executor_runs; then
        log "start the executor container again"
        logged compose --profile executors up -d --no-deps executor-linux \
            || log "warning: the executor container did not start again"
    else
        log "the executor container does not run; it is left as it is"
    fi
}

# Put back the database copy in the data volume. The server is stopped.
restore_database() {
    _vol="$(docker volume ls -q \
        --filter "label=com.docker.compose.project=$PERRY_UPDATE_PROJECT" \
        --filter "label=com.docker.compose.volume=perry-data" 2> /dev/null | head -n 1)"
    [ -n "$_vol" ] || _vol="${PERRY_UPDATE_PROJECT}_perry-data"
    log "restore the database from $PERRY_UPDATE_BACKUP in the volume $_vol"
    # The single quotes are on purpose: the shell in the helper container expands $1.
    # shellcheck disable=SC2016
    logged docker run --rm -v "$_vol:/data" "$PERRY_UPDATE_UPDATER_IMAGE" sh -c '
        set -e
        test -f "/data/$1"
        rm -f /data/perry.db-wal /data/perry.db-shm
        cp "/data/$1" /data/perry.db.restore
        mv /data/perry.db.restore /data/perry.db' sh "$PERRY_UPDATE_BACKUP"
}

rollback() {
    write_file "$REASON_FILE" "$1"
    set_state rolling_back
    log "roll back: $1"
    # The new server must be stopped before the database is replaced. If it cannot be
    # stopped, do not touch the database: the result is failed, and the files stay for repair.
    logged compose stop perry-server
    if server_runs; then
        log "the server still runs; stop it with docker"
        _cid="$(compose ps -q perry-server 2> /dev/null | head -n 1)"
        [ -z "$_cid" ] || logged docker kill "$_cid"
        if server_runs; then
            write_result failed "$1. The rollback failed: the new server cannot be stopped, so the database was not restored"
            set_state failed
            log "the new server cannot be stopped"
            exit 1
        fi
    fi
    if [ -f "$PREV_FILE" ]; then
        cat "$PREV_FILE" > "$PERRY_UPDATE_ENV_FILE"
        log "compose.env is back"
    else
        log "warning: there is no copy of compose.env"
    fi
    _note=""
    if ! restore_database; then
        log "warning: the database was not restored"
        _note=" (the database copy was not restored)"
    fi
    if ! logged compose up -d --no-deps --force-recreate perry-server; then
        write_result failed "$1. The rollback failed: the old server did not start$_note"
        set_state failed
        log "the old server did not start"
        exit 1
    fi
    if ! wait_healthy "$PERRY_UPDATE_SERVER_IMAGE_FROM"; then
        write_result failed "$1. The rollback failed: the old server does not answer$_note"
        set_state failed
        log "the old server does not answer"
        exit 1
    fi
    refresh_executor
    write_result rolled_back "$1$_note"
    set_state rolled_back
    log "the rollback is done"
    exit 0
}

if [ -f "$RESULT_FILE" ]; then
    log "the result exists already: $(head -n 1 "$RESULT_FILE")"
    exit 0
fi
[ "$resume" -eq 0 ] || log "resume"
STATE="$(get_state)"
log "start (state $STATE): to $PERRY_UPDATE_SERVER_IMAGE_TO"

if [ "$STATE" = rolling_back ]; then
    rollback "$(cat "$REASON_FILE" 2> /dev/null || echo "the update was stopped")"
fi

# Step 1: compose.env. The copy is made once, with a move, so a copy is never half written.
if [ "$STATE" = new ]; then
    if [ ! -f "$PREV_FILE" ]; then
        if ! cp "$PERRY_UPDATE_ENV_FILE" "$PREV_FILE.tmp" || ! mv "$PREV_FILE.tmp" "$PREV_FILE"; then
            write_result failed "cannot copy $PERRY_UPDATE_ENV_FILE. Nothing changed."
            set_state failed
            exit 1
        fi
    fi
    set_env "$PERRY_UPDATE_ENV_FILE" PERRY_SERVER_IMAGE "$PERRY_UPDATE_SERVER_IMAGE_TO"
    set_env "$PERRY_UPDATE_ENV_FILE" PERRY_EXECUTOR_IMAGE "$PERRY_UPDATE_EXECUTOR_IMAGE_TO"
    set_state env_written
    STATE=env_written
fi

# Step 2: swap the server.
if [ "$STATE" = env_written ]; then
    set_state swapping
    if ! logged compose up -d --no-deps perry-server; then
        rollback "docker compose could not start the new server"
    fi
    set_state swapped
    STATE=swapped
fi
if [ "$STATE" = swapping ]; then
    # A run stopped inside the swap. Make the swap again.
    if ! logged compose up -d --no-deps perry-server; then
        rollback "docker compose could not start the new server"
    fi
    set_state swapped
    STATE=swapped
fi

# Step 3: check the new server.
if [ "$STATE" = swapped ]; then
    if ! wait_healthy "$PERRY_UPDATE_SERVER_IMAGE_TO"; then
        rollback "the new server did not run and answer in $TIMEOUT seconds"
    fi
    set_state healthy
    STATE=healthy
fi

# Step 4: the executor, and the result.
refresh_executor
write_result "done" ""
set_state "done"
log "the update is done"
exit 0
