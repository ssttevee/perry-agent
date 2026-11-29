# WI-050: Runtime and git follow-ups

- Status: todo
- Wave: 12
- Depends on: WI-044
- Path: `crates/perry-runner`, `crates/perry-git`, `crates/perry-server`, `crates/perry-scheduler`, `docker/`
- Branch:

## Goal

Do the runtime and git row of `docs/design-v3.md` section 7.

## Scope

- Git credentials for pi sessions: the runner writes a credential helper (or `GIT_CONFIG_*` env with a store file of mode 0600) from the `git.<host>` secrets, so that `git push` and `git fetch` in a session work. Do not show the secret in logs or in pi env dumps where avoidable.
- `GitOp::Checkout`, so that `fixed_branch` schedules work (a schedule run checks out the branch in the project checkout or in a worktree, as the design says).
- Optimistic locking for schedule `PATCH` (if WI-049 adds revisions first, reuse them; else add `If-Match` here). Coordinate: WI-049 owns the revision column of schedules.
- Rebuild the session activity guards after a runner reconnect; the six-hour guard cap as a `[docker]` setting.
- Files API: a component-wise `openat` walk (no symlink race between the check and the open).
- Dockerfiles: BuildKit cache mounts with ids that include a build argument (default `main`), so that images of two branches do not share a stale target cache. Document it in `docker/runner/README.md` and `scripts/check-all.sh`.
- Migration `0010` if needed.

## Acceptance criteria

- Runner tests with a local bare repository: push with a credential through the helper, checkout of a fixed branch.
- Server tests: guard rebuild after a reconnect, the guard cap setting.
- Runner test: a symlink swap during a read cannot escape the root (where the OS lets the test do it).
- Root passes fmt, clippy and tests; `scripts/check-all.sh --docker` builds the images.

## Log
