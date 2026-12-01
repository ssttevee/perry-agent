#!/usr/bin/env bash
# Test of deploy/update.sh with a fake `docker`, `wget` and `sleep` on the PATH (WI-114).
# shellcheck disable=SC1010,SC2319
# No real Docker is used. Run it: bash deploy/tests/update.test.sh
#
# The fake docker keeps its state in files in the sandbox directory:
#   server.image  the image that `compose up perry-server` read from the env file
#   server.up     exists after `compose up perry-server`
#   calls.log     one line for each docker call
# The test sets these to control the fake:
#   BAD_IMAGE     a server image that does not answer (wget fails for it)
#   CRASH_IMAGE   a server image whose container is restarting all the time
#   OLD_FAILS     the old server does not start after a rollback
#   RESTORE_FAILS the helper container of the database restore fails
#   EXECUTOR_UP   the executor container runs
#   UP_FAILS      `compose up` fails for this image
#   STOP_FAILS    `compose stop` and `docker kill` fail
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="$HERE/../update.sh"
fail=0
pass=0

check() { # description, condition result (0 = ok)
    if [ "$2" -eq 0 ]; then pass=$((pass + 1)); else fail=$((fail + 1)); echo "FAIL: $1" >&2; fi
}
contains() { grep -q -- "$2" "$1" 2> /dev/null; }

# A sandbox: the fake programs, a deploy directory and the parameter file.
new_sandbox() {
    SB="$(mktemp -d)"
    BIN="$SB/bin"
    mkdir -p "$BIN" "$SB/deploy/.generated/update"
    cat > "$BIN/docker" <<'FAKE'
#!/bin/sh
# The fake docker.
echo "$*" >> "$SB/calls.log"
env_value() { sed -n "s/^$1=//p" "$SB/env_file_path" 2> /dev/null; }
# Find --env-file and -f in a compose call.
envfile=""
prev=""
for a in "$@"; do
    [ "$prev" = "--env-file" ] && envfile="$a"
    prev="$a"
done
case "$1" in
    compose)
        case " $* " in
            *" ps -q executor-linux "*)
                [ -n "${EXECUTOR_UP:-}" ] && echo exec1
                exit 0;;
            *" ps -q perry-server "*)
                [ -f "$SB/server.up" ] && echo srv1
                exit 0;;
            *" stop perry-server"*)
                [ -n "${STOP_FAILS:-}" ] && exit 1
                rm -f "$SB/server.up"; echo stopped >> "$SB/events"; exit 0;;
            *" up "*"executor-linux"*)
                echo "executor-up $(sed -n 's/^PERRY_EXECUTOR_IMAGE=//p' "$envfile")" >> "$SB/events"
                exit 0;;
            *" up "*"perry-server"*)
                image="$(sed -n 's/^PERRY_SERVER_IMAGE=//p' "$envfile")"
                if [ -n "${UP_FAILS:-}" ] && [ "$image" = "$UP_FAILS" ]; then exit 1; fi
                if [ -n "${OLD_FAILS:-}" ] && [ "$image" = "$OLD_FAILS" ]; then exit 1; fi
                echo "$image" > "$SB/server.image"
                touch "$SB/server.up"
                echo "server-up $image" >> "$SB/events"
                exit 0;;
        esac
        exit 0;;
    inspect)
        case "$*" in
            *State.Running*Restarting*)
                if [ -n "${CRASH_IMAGE:-}" ] && [ "$(cat "$SB/server.image")" = "$CRASH_IMAGE" ]; then
                    echo "false true"
                else
                    echo "true false"
                fi;;
            *Config.Image*) cat "$SB/server.image";;
            *State.Running*) if [ -f "$SB/server.up" ]; then echo true; else echo false; fi;;
        esac
        exit 0;;
    kill) [ -n "${STOP_FAILS:-}" ] && exit 1; rm -f "$SB/server.up"; echo killed >> "$SB/events"; exit 0;;
    volume) echo "perry_perry-data"; exit 0;;
    run)
        echo "restore" >> "$SB/events"
        [ -n "${RESTORE_FAILS:-}" ] && exit 1
        exit 0;;
esac
exit 0
FAKE
    cat > "$BIN/wget" <<'FAKE'
#!/bin/sh
[ -f "$SB/server.up" ] || exit 1
[ -n "${BAD_IMAGE:-}" ] && [ "$(cat "$SB/server.image")" = "$BAD_IMAGE" ] && exit 1
exit 0
FAKE
    printf '#!/bin/sh\nexit 0\n' > "$BIN/sleep"
    chmod +x "$BIN/docker" "$BIN/wget" "$BIN/sleep"
    cat > "$SB/deploy/.generated/compose.env" <<ENV
PERRY_HOST=perry.localhost
PERRY_SERVER_IMAGE=reg/perry-server:old
PERRY_VERSION=0.0.1
ENV
    UPD="$SB/deploy/.generated/update"
    cat > "$UPD/u1.params" <<PARAMS
PERRY_UPDATE_ID='u1'
PERRY_UPDATE_PROJECT='perry'
PERRY_UPDATE_DEPLOY_DIR='$SB/deploy'
PERRY_UPDATE_ENV_FILE='$SB/deploy/.generated/compose.env'
PERRY_UPDATE_COMPOSE_FILE='$SB/deploy/compose.yaml'
PERRY_UPDATE_DIR='$UPD'
PERRY_UPDATE_SERVER_IMAGE_FROM='reg/perry-server:old'
PERRY_UPDATE_SERVER_IMAGE_TO='reg/perry-server:new'
PERRY_UPDATE_EXECUTOR_IMAGE_TO='reg/perry-executor:new'
PERRY_UPDATE_BACKUP='perry.db.pre-u1'
PERRY_UPDATE_HEALTH_URL='http://perry-server:8080/api/v1/version'
PERRY_UPDATE_UPDATER_IMAGE='docker:27.5.1-cli'
PERRY_UPDATE_TIMEOUT='4'
PARAMS
    echo "reg/perry-server:old" > "$SB/server.image"
    touch "$SB/server.up"
    : > "$SB/events"
    export SB
    export PATH="$BIN:$PATH"
    export PERRY_UPDATE_DIR="$UPD"
    export PERRY_UPDATE_POLL=1
    unset STOP_FAILS BAD_IMAGE CRASH_IMAGE OLD_FAILS RESTORE_FAILS EXECUTOR_UP UP_FAILS
}

run_update() { sh "$SCRIPT" "$@" > "$SB/out.log" 2>&1; }

# 1. Success.
new_sandbox
EXECUTOR_UP=1 run_update u1
rc=$?
check "success: exit 0" $rc
check "success: result is done" "$(head -n 1 "$UPD/u1.result" | grep -qx done; echo $?)"
check "success: state is done" "$(grep -qx done "$UPD/u1.state"; echo $?)"
check "success: compose.env has the new server image" "$(contains "$SB/deploy/.generated/compose.env" '^PERRY_SERVER_IMAGE=reg/perry-server:new$'; echo $?)"
check "success: compose.env has the new executor image" "$(contains "$SB/deploy/.generated/compose.env" '^PERRY_EXECUTOR_IMAGE=reg/perry-executor:new$'; echo $?)"
check "success: other lines stay" "$(contains "$SB/deploy/.generated/compose.env" '^PERRY_HOST=perry.localhost$'; echo $?)"
check "success: the old env is kept" "$(contains "$UPD/u1.env.prev" '^PERRY_SERVER_IMAGE=reg/perry-server:old$'; echo $?)"
check "success: the executor starts again with the new image" "$(contains "$SB/events" '^executor-up reg/perry-executor:new$'; echo $?)"
check "success: no restore" "$(! contains "$SB/events" '^restore$'; echo $?)"
check "success: the log exists" "$(contains "$UPD/u1.log" 'the update is done'; echo $?)"
# A second run does nothing.
: > "$SB/calls.log"
run_update u1
check "a finished update is not run again" "$([ ! -s "$SB/calls.log" ]; echo $?)"
rm -rf "$SB"

# 2. The executor is not started when it does not run.
new_sandbox
run_update u1
check "executor that does not run stays stopped" "$(! contains "$SB/events" 'executor-up'; echo $?)"
rm -rf "$SB"

# 3. The new server does not answer: rollback.
new_sandbox
BAD_IMAGE=reg/perry-server:new run_update u1
rc=$?
check "health failure: exit 0" $rc
check "health failure: result is rolled_back" "$(head -n 1 "$UPD/u1.result" | grep -qx rolled_back; echo $?)"
check "health failure: the reason is in the result" "$(contains "$UPD/u1.result" 'did not run and answer in 4 seconds'; echo $?)"
check "health failure: compose.env is back" "$(cmp -s "$SB/deploy/.generated/compose.env" "$UPD/u1.env.prev"; echo $?)"
check "health failure: the database is restored" "$(contains "$SB/events" '^restore$'; echo $?)"
check "health failure: the restore names the copy" "$(contains "$SB/calls.log" 'perry.db.pre-u1'; echo $?)"
check "health failure: the volume comes from the labels" "$(contains "$SB/calls.log" 'perry_perry-data:/data'; echo $?)"
check "health failure: the old server runs" "$(grep -qx 'reg/perry-server:old' "$SB/server.image"; echo $?)"
# Order: new server, stop, restore, old server.
order="$(tr '\n' ' ' < "$SB/events")"
case "$order" in
    "server-up reg/perry-server:new stopped restore server-up reg/perry-server:old ") check "health failure: the order of the steps" 0;;
    *) check "health failure: the order of the steps ($order)" 1;;
esac
rm -rf "$SB"

# 4. The new server crashes at start (the container restarts all the time).
new_sandbox
CRASH_IMAGE=reg/perry-server:new run_update u1
check "crash: result is rolled_back" "$(head -n 1 "$UPD/u1.result" | grep -qx rolled_back; echo $?)"
rm -rf "$SB"

# 5. compose up fails for the new image.
new_sandbox
UP_FAILS=reg/perry-server:new run_update u1
check "up failure: result is rolled_back" "$(head -n 1 "$UPD/u1.result" | grep -qx rolled_back; echo $?)"
check "up failure: the reason" "$(contains "$UPD/u1.result" 'could not start the new server'; echo $?)"
rm -rf "$SB"

# 6. The restore fails: the old server starts anyway, and the result says so.
new_sandbox
BAD_IMAGE=reg/perry-server:new RESTORE_FAILS=1 run_update u1
check "restore failure: result is rolled_back" "$(head -n 1 "$UPD/u1.result" | grep -qx rolled_back; echo $?)"
check "restore failure: the result says it" "$(contains "$UPD/u1.result" 'database copy was not restored'; echo $?)"
rm -rf "$SB"

# 7. The old server does not start after the rollback: failed.
new_sandbox
BAD_IMAGE=reg/perry-server:new OLD_FAILS=reg/perry-server:old run_update u1
rc=$?
check "rollback failure: exit 1" "$([ $rc -eq 1 ]; echo $?)"
check "rollback failure: result is failed" "$(head -n 1 "$UPD/u1.result" | grep -qx failed; echo $?)"
rm -rf "$SB"

# 8. Resume after a stop in the middle, with compose.env already changed.
new_sandbox
cp "$SB/deploy/.generated/compose.env" "$UPD/u1.env.prev"
sed 's#perry-server:old#perry-server:new#' "$UPD/u1.env.prev" > "$SB/deploy/.generated/compose.env"
echo env_written > "$UPD/u1.state"
run_update --resume u1
check "resume from env_written: result is done" "$(head -n 1 "$UPD/u1.result" | grep -qx done; echo $?)"
check "resume: the old env copy is not overwritten" "$(contains "$UPD/u1.env.prev" '^PERRY_SERVER_IMAGE=reg/perry-server:old$'; echo $?)"
check "resume: the log says resume" "$(contains "$UPD/u1.log" ' resume$'; echo $?)"
rm -rf "$SB"

# 9. Resume after the swap, when the new server does not answer: rollback.
new_sandbox
cp "$SB/deploy/.generated/compose.env" "$UPD/u1.env.prev"
sed 's#perry-server:old#perry-server:new#' "$UPD/u1.env.prev" > "$SB/deploy/.generated/compose.env"
echo "reg/perry-server:new" > "$SB/server.image"
echo swapped > "$UPD/u1.state"
BAD_IMAGE=reg/perry-server:new run_update --resume u1
check "resume from swapped: rolled_back" "$(head -n 1 "$UPD/u1.result" | grep -qx rolled_back; echo $?)"
check "resume from swapped: no second swap before the check" "$(grep -c 'up -d --no-deps perry-server' "$SB/calls.log" | grep -qx 0; echo $?)"
rm -rf "$SB"

# 10. Resume in the middle of a rollback.
new_sandbox
cp "$SB/deploy/.generated/compose.env" "$UPD/u1.env.prev"
sed 's#perry-server:old#perry-server:new#' "$UPD/u1.env.prev" > "$SB/deploy/.generated/compose.env"
echo "reg/perry-server:new" > "$SB/server.image"
echo rolling_back > "$UPD/u1.state"
echo "the new server did not answer" > "$UPD/u1.reason"
run_update --resume u1
check "resume from rolling_back: rolled_back" "$(head -n 1 "$UPD/u1.result" | grep -qx rolled_back; echo $?)"
check "resume from rolling_back: the reason is kept" "$(contains "$UPD/u1.result" 'the new server did not answer'; echo $?)"
check "resume from rolling_back: compose.env is back" "$(cmp -s "$SB/deploy/.generated/compose.env" "$UPD/u1.env.prev"; echo $?)"
rm -rf "$SB"

# 10b. The new server cannot be stopped: the database is not touched.
new_sandbox
BAD_IMAGE=reg/perry-server:new STOP_FAILS=1 run_update u1
rc=$?
check "stop failure: exit 1" "$([ $rc -eq 1 ]; echo $?)"
check "stop failure: result is failed" "$(head -n 1 "$UPD/u1.result" | grep -qx failed; echo $?)"
check "stop failure: no restore" "$(! contains "$SB/events" '^restore$'; echo $?)"
rm -rf "$SB"

# 10c. compose stop fails, but docker kill works: the rollback goes on.
new_sandbox
BAD_IMAGE=reg/perry-server:new run_update u1
check "normal stop: no kill" "$(! contains "$SB/events" '^killed$'; echo $?)"
rm -rf "$SB"

# 11. Bad input.
new_sandbox
sh "$SCRIPT" > /dev/null 2>&1
check "no id is an error" "$([ $? -eq 2 ]; echo $?)"
sh "$SCRIPT" "../x" > /dev/null 2>&1
check "a bad id is an error" "$([ $? -eq 2 ]; echo $?)"
sh "$SCRIPT" nope > /dev/null 2>&1
check "a missing parameter file is an error" "$([ $? -eq 2 ]; echo $?)"
rm -rf "$SB"

# 12. The external mode (WI-123): the mode lines stay in compose.env, after an update and after
# a rollback. update.sh has no branch for the mode: compose.yaml includes the mode file.
new_sandbox
printf 'PERRY_MODE=external\nPERRY_PUBLIC_URL=https://perry.home.example\nPERRY_HTTP_BIND_ADDR=192.0.2.10\n' \
    >> "$SB/deploy/.generated/compose.env"
run_update u1
check "external mode: success" "$(head -n 1 "$UPD/u1.result" | grep -qx done; echo $?)"
check "external mode: PERRY_MODE stays" "$(contains "$SB/deploy/.generated/compose.env" '^PERRY_MODE=external$'; echo $?)"
check "external mode: the bind address stays" "$(contains "$SB/deploy/.generated/compose.env" '^PERRY_HTTP_BIND_ADDR=192.0.2.10$'; echo $?)"
check "external mode: only compose.yaml is used" "$(! grep -- '-f ' "$SB/calls.log" | grep -v -- "-f $SB/deploy/compose.yaml --env-file" | grep -q compose; echo $?)"
rm -rf "$SB"
new_sandbox
printf 'PERRY_MODE=external\nPERRY_PUBLIC_URL=https://perry.home.example\n' >> "$SB/deploy/.generated/compose.env"
BAD_IMAGE=reg/perry-server:new run_update u1
check "external mode rollback: result is rolled_back" "$(head -n 1 "$UPD/u1.result" | grep -qx rolled_back; echo $?)"
check "external mode rollback: compose.env is back" "$(cmp -s "$SB/deploy/.generated/compose.env" "$UPD/u1.env.prev"; echo $?)"
check "external mode rollback: PERRY_MODE is back" "$(contains "$SB/deploy/.generated/compose.env" '^PERRY_MODE=external$'; echo $?)"
rm -rf "$SB"
# An old compose.env has no PERRY_MODE. The update does not add it.
new_sandbox
run_update u1
check "old env: no PERRY_MODE is added" "$(! contains "$SB/deploy/.generated/compose.env" 'PERRY_MODE'; echo $?)"
rm -rf "$SB"

echo "update.test.sh: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
