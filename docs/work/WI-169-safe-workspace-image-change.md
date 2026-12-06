# WI-169: A workspace image change must not take the workspace down

- Status: done
- Wave: 58
- Depends on: –
- Path: `crates/perry-server` (the workspace `PATCH` route, `recreate`, the image check and the container creation in `docker/`), `docs/design.md`
- Branch: `perry/s-efb5cf5b`

## Goal

A live change (2026-12-04) set `image_override` to an image that was not on the host and could not be pulled. The `PATCH` was accepted. The next `recreate` removed the old container, then failed to pull the image. The workspace had no container and the state `error` until the override was cleared and a session read started the runner again.

## Scope

1. `PATCH /workspaces/{ws}` with `image_override` (and `runner_image`): check that the image is on the host, or pull it, before the change is saved. If neither works, answer 400 (or 409) with the image name and the Docker error, and change nothing.
2. Re-creation (`recreate`, the image check, an update): get the new image first (local or pull). Only then stop and remove the old container. If the image cannot be had, keep the old container running, keep the state, and log the error once.
3. `recreate` of a workspace that has no container: start the runner (or answer clearly), and clear a stale `error` state when the start works.
4. Tests with the fake Docker of the tests: a missing image on `PATCH`, a pull failure on `recreate` (the old container stays), a recreate without a container.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

- 2026-12-06: Done on the branch `perry/s-efb5cf5b`.
  - Plan: a draft plan, reviewed by `gpt-6.1-terra`. It found the self-update fallback, the rights for a pull with `runner_image`, and the log repeat. All three are in the change.
  - `WorkspaceRuntime::recreate` gets the image of the workspace (local or pull) before it stops and removes the old container. A failure changes no container and no state. A workspace without a container in the state `starting`, `running` or `error` is started; a success sets `running`. A dead container of such a workspace is created again and started. A stopped workspace stays stopped and needs no image. A running container in the state `stopping` or `stopped` is not started again. The state `removing` gives a conflict.
  - `ensure_image` logs the first failed pull of an image as an error, and the next failures of the same image at the level `debug`, until a pull works. So the periodic image check does not repeat the error.
  - New `WorkspaceRuntime::check_image`, `WorkspaceHost::check_image` and `WorkspaceHooks::check_image`. `PATCH /workspaces/{ws}` checks a new `image_override` and a new `runner_image` before it saves anything. An instance admin can make the host pull. For other users (`runner_image` only) the image must be on the host. A failure gives 400 `image_unavailable` with the image and the Docker error. A clear and the same value need no check. `runner_image` is now saved trimmed, and only spaces clear it.
  - Self-update `fall_back`: after it puts the old image back, it checks the workspace first. A container that is current is not created again, so a failure before the removal does not end the sessions.
  - Tests: `docker/tests.rs` (a pull failure on recreate keeps the running and the stopped container, a recreate without a container, a dead container, the stop intent, the state `removing`, `check_image`), `tests/api.rs` (a missing image on PATCH changes nothing; trim of `runner_image`), `update/tests.rs` (the fallback does not recreate a current container).
  - Code review by `gpt-6.1-terra`: four findings (the stop intent, the update fallback, the trim of `runner_image`, a pull in a no-op recreate). All are fixed, with tests.
  - `docs/design.md`: the rules of a safe image change.
  - Checks: Linux `scripts/check-all.sh`: all steps ok except 9 tests of `perry-runner/tests/ssh_agents.rs`. They fail on the base commit `99bf3747` too, so this change does not cause them. Windows (`run_on`): all checks passed. macOS: not checked, because no macOS executor is online.

## Follow-ups

- `perry-runner/tests/ssh_agents.rs`: 9 tests fail in the workspace container (also on `main`): "Perry unlocks only the passphrase of its own SSH keys". Find the cause (perhaps the OpenSSH 9.2 prompt text).
- `perry-runner/tests/daemon.rs` `the_environment_settings_reach_new_pi_processes_and_a_change_restarts_idle_ones` fails when `XDG_CACHE_HOME` is set in the environment of the test (the workspace container sets it). The test must clear the variable.
- `cargo test -p perry-server --test api` alone does not compile: `ProjectId::new()` needs the feature `generate` of `perry-protocol`. Add the feature to the dev-dependencies of `perry-server`.
- `run_on` with `os=windows`: the executor shell is `cmd`, and the environment of the workspace sends `RUSTC_WRAPPER=sccache`, which the Windows PC does not have. The command that worked: `set RUSTC_WRAPPER=&& "C:\Program Files\Git\bin\bash.exe" -c "unset RUSTC_WRAPPER; scripts/check-all.sh"`. Set the shell of the executor to Git Bash, or do not send `RUSTC_WRAPPER`.
