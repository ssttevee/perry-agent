# WI-113: Local registry, dev image builds and the build id

- Status: in-progress
- Wave: 34
- Depends on: 111
- Path: `deploy/` (compose, `setup.sh`), `docker/runner/entrypoint.sh`, `crates/perry-server` (registry env for workspace containers, `/api/v1/version`), `crates/perry-runner` (build id), `scripts/dev/`, `docs/`
- Branch: ssttevee/dev-registry-images

## Goal

See `docs/design-v8.md` section 5. An agent in the dev workspace builds all Perry images with one command and pushes them to a registry that the host Docker daemon can pull from.

## Scope

- Compose: `registry` service (`registry:3`, pinned), profile `dev`, volume `perry-registry`, port `127.0.0.1:5050:5000`, on the stack network as `perry-registry`. `setup.sh --dev` turns the profile on and writes `PERRY_DEV_REGISTRY=perry-registry:5000` and `PERRY_DEPLOY_DIR=<absolute deploy dir>` to `compose.env`.
- Server: when `PERRY_DEV_REGISTRY` is set, give it to the workspace containers. Check that the workspace containers are on a network that reaches `perry-registry`; if not, connect them.
- `entrypoint.sh`: start dockerd with `--insecure-registry "$PERRY_DEV_REGISTRY"` when it is set.
- `scripts/dev/images.sh [--push] [--tag <tag>]`: default tag `dev-<short sha>` (`-dirty` with changes). Build `perry-server`, `perry-workspace`, `perry-workspace-dev` and `perry-executor` for the host architecture with buildx and the cache in `/ws/cache/buildkit`. Reuse `scripts/release/images.sh` where it can. Push as `$PERRY_DEV_REGISTRY/perry-<name>:<tag>`.
- `scripts/dev/registry-gc.sh`: keep the 5 newest `dev-*` tags for each image, then run the registry garbage collection.
- Build id: `<version>+<git sha>[.dirty]` from `build.rs` in the server and the runner. `PERRY_BUILD_ID` overrides it (the Dockerfiles pass it, because `.git` is not in the build context). `/api/v1/version` gets `build`. The runner reports it in its hello. Settings > Instance shows it.
- Docs: `deploy/README.md` (the dev profile), `docs/release.md` (dev builds are not releases).

## Acceptance criteria

- On the live stack with the dev profile: in a workspace container, `scripts/dev/images.sh --push` works, and `docker pull localhost:5050/perry-server:<tag>` on the host works.
- `/api/v1/version` reports the build id. Tests for the build id and the version field.
- `bash -n` and `shellcheck` on the scripts. `scripts/check-all.sh` passes.

## Log

## Follow-ups
