# WI-169: A workspace image change must not take the workspace down

- Status: in-progress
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

## Follow-ups
