# WI-053: Runtime follow-ups

- Status: in-progress
- Wave: 12
- Depends on: WI-044
- Path: `crates/perry-runner`, `crates/perry-server`, `docker/`, `scripts/check-all.sh`
- Branch: ssttevee/runtime-follow-ups

## Goal

Do the runtime row of `docs/design-v3.md` section 7.

## Scope

- Rebuild the session activity guards after a runner reconnect (from the session states that the runner reports), and the six-hour guard cap as a `[docker]` setting.
- Files API: a component-wise `openat` walk (no symlink race between the path check and the open).
- Dockerfiles: BuildKit cache mounts with ids that include a build argument (default `main`), so that images of two branches do not share a stale target cache. Document it in `docker/runner/README.md` and in `scripts/check-all.sh`.
- Old runners: the runner answers a request type that it does not know with an `error {code: "unsupported"}` at once (no 80 s timeout). When the image of a running runner differs from `docker.runner_image` and no session of the workspace runs, the server makes the container again (as `POST /workspaces/{ws}/recreate` does); else it logs the drift and the admin settings show "Runner image is out of date". (Found in the WI-045 check: an old runner ignored `models` and the call timed out after 80 s.)
- Migration `0010` only if needed.

## Acceptance criteria

- Server tests: guard rebuild after a reconnect, the guard cap setting.
- Runner test: a symlink swap during a read cannot escape the root (where the OS lets the test do it).
- Root passes fmt, clippy and tests; `scripts/check-all.sh --docker` builds the images.

## Log
