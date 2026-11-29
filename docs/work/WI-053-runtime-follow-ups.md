# WI-053: Runtime follow-ups

- Status: done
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

### What was done

- Guard rebuild: the follow-up of WI-025 was stale. After a reconnect the client resyncs each tracked session, and the runner then sends `session_state` for it, so the pool takes the guards again. No code change was needed. Test: `a_reconnect_rebuilds_the_guards_of_running_sessions` (counts the guards that the host gave out).
- `[docker] session_guard_max_quiet_secs` (default 21600, 0 is refused) goes to `RunnerPool::with_hold_max_quiet`. Tests: default and parse, zero refused, a one second cap releases a quiet run.
- Runner daemon: a frame that does not parse but has a numeric `id` gets `error {code: "unsupported"}` (other bad frames: `bad_message`, no id). Test over a raw WebSocket.
- Image drift: `WorkspaceRuntime::runner_image_outdated` (`Option<bool>`), `WorkspaceHost::runner_image_outdated`, `RunnerPool::check_image_drift` with a periodic loop (`docker.image_check_interval_secs`, default 300, 0 = off), `Workspace.runner_image_outdated` in the REST type, the list, get and `workspace_updated` events, and the settings text "Runner image is out of date". No migration (0010 was not needed).
- Files API: `daemon/fs.rs` walks each component with `rustix::fs::openat` and `O_NOFOLLOW`. The root opens from `/` the same way. The runner follows symlinks by itself under the root (a link out of the root is an error, as before). Tests: links in and out of the root, loops, a directory swap during 30 000 reads, and a swapped root ancestor.
- Dockerfiles: `ARG CACHE_SUFFIX=main`. The `target` cache ids are `perry-runner-target-<s>`, `perry-server-target-<s>`, `perry-ui-target-<s>`, `perry-ui-tools-<s>`. The Cargo registry caches have shared ids. `check-all.sh --docker` passes the branch name (`PERRY_CACHE_SUFFIX` overrides, `detached` fallback). Documented in `docker/runner/README.md`.
- Docs: design 8.1 and 14, `deploy/README.md` upgrade, `docs/perry-server.example.toml`.

### Review (codex gpt-6.1-terra, high effort)

Three high findings, all fixed in "server: fix the review findings of the image check and the root open":

1. A prompt could start while the check recreates the runner. Fix: `client()` notes the use time under the lifecycle read lock, and the check treats a runner as busy for 30 s after a request (shorter when the check interval is shorter).
2. The root could change between the canonical check and the open. Fix: `open_root` opens each component from `/` with `O_NOFOLLOW`.
3. An uncertain runner could look idle (no slot, index error, a new connection before the resync). Fix: all of these are busy now, and a connection must be up for 30 s.

### Not done and limits

- No deterministic test for the 30 s use window (the timing tests use a one second window).
- Absolute symlinks work only when they start with the canonical root. A link through a non-canonical path (for example `/var/...` on macOS) is refused.
- `git` runs for `changes` and `diff` as its own process. A swap during a `diff` is not covered by the walk. The runner still trusts the agent user there.
- The image check only covers runners that have a pool connection. A busy runner is never replaced by it. After a replacement, idle sessions become `stopped` and start again at the next prompt.
- Terminal watches are not rebuilt after a reconnect (the guards of watched terminals end with the connection, and the watch itself is not on the new connection until a client subscribes again).
- Linux was not run natively here. `scripts/check-all.sh --docker` (final run, with the branch cache suffix) passed: root and ui fmt, clippy, tests, wasm check, and both image builds. The runner image builds `fs.rs` on Linux.

## Follow-ups

- Rebuild terminal watches and their guards after a reconnect (WI-039 follow-up, still open).
- A test with a controlled prompt start during the image check (needs a hook in the pool).
- `diff` of a renamed file (WI-037) is still open.
