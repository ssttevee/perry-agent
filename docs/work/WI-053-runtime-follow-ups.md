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

### Plan (from codex gpt-6.1-terra, high effort; summary)

1. Guards: the runner sends the current `SessionState` in the resync of each tracked session. The pool uses it to rebuild the guards and keeps the event order. A `[docker]` setting `session_guard_max_quiet_secs` (default 21600) sets the cap. Tests: reconnect with running, `waiting_ui`, idle and unknown sessions, and the default and set cap.
2. Runner: keep the request `id` when typed parsing fails, and answer `error {code: "unsupported"}` at once. Tests: unknown type, known type with bad fields, bad id.
3. Image drift: a runtime call that compares image IDs and returns `Option<bool>` (`None` = unknown, never "current"). A periodic check and a check after connect. Recheck under the lifecycle write lock before `recreate`. Do not recreate while a session or a watched terminal is active, or while the state is uncertain. Field `runner_image_outdated` on the workspace API, UI text "Runner image is out of date".
4. Files: `rustix` 1.1 (feature `fs`) with `openat` and `NOFOLLOW` for each component. Test with a directory swap to a symlink during reads.
5. Dockerfiles: `ARG CACHE_SUFFIX=main` in cache ids. `check-all.sh --docker` passes the branch name. Document it.
6. Docs and work item. Main risk: a recreate during a reconnect or a new activity start.
