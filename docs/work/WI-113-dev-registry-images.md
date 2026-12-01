# WI-113: Local registry, dev image builds and the build id

- Status: done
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

### What I did

- Build id: `build/build_id.rs` (included by `crates/perry-server/build.rs` and `crates/perry-runner/build.rs`) makes `PERRY_BUILD_ID` as `<version>+<git sha, 12 characters>[.dirty]`. A non-empty `PERRY_BUILD_ID` in the environment wins. Without git, the id is `<version>+unknown`. The build script watches HEAD, the current ref, the index, `packed-refs` (through `git rev-parse --git-path`, so linked worktrees work) and the directories `crates`, `build`, `Cargo.toml` and `Cargo.lock`. The dirty flag looks at those paths only.
- `docker/server/Dockerfile` and `docker/runner/Dockerfile` take the build argument `PERRY_BUILD_ID` (`.git` is not in the context). The workspace-dev image inherits the runner binary.
- Protocol: `VersionResponse.build` and `RunnerToServer::HelloAck.build` are optional with `serde(default)`. `ClientEvent::Connected` has `build`. The server logs the runner build when a runner connects. The protocol version is the same.
- `/api/v1/version` reports `build`. Settings > Instance pages show "Server build ..." under the header (`SettingsPane.server_build`; `Store::server_build`). The UI fixture sends a build id.
- Server: `DockerConfig.dev_registry` (the server reads `PERRY_DEV_REGISTRY` from its environment) and each new workspace container gets `PERRY_DEV_REGISTRY`. The workspace container is created on `config.network`, the stack network (`ensure_network` makes it if it is missing), so `perry-registry` resolves. I added no code to connect a network: a workspace container always joins that network at creation.
- `docker/runner/entrypoint.sh` adds `--insecure-registry "$PERRY_DEV_REGISTRY"` to dockerd when the variable is set.
- Compose: service `registry` (`registry:3.0.0`, profile `dev`, volume `perry-registry`, `127.0.0.1:${PERRY_REGISTRY_PORT:-5050}:5000`, alias `perry-registry`, `REGISTRY_STORAGE_DELETE_ENABLED=true`). The server gets `PERRY_DEV_REGISTRY` from the compose environment.
- `deploy/setup.sh --dev`: checks the registry port, pulls the registry image, writes `COMPOSE_PROFILES=dev`, `PERRY_REGISTRY_IMAGE`, `PERRY_REGISTRY_PORT`, `PERRY_DEV_REGISTRY=perry-registry:5000` and `PERRY_DEPLOY_DIR=<absolute deploy dir>` to `compose.env`.
- `scripts/dev/images.sh [--push] [--tag T] [--image N] [--dry-run]`. It builds the four images for the host architecture. It does not call `scripts/release/images.sh`: that script needs a release version, uses fixed release tags and cannot build `workspace-dev`. server, workspace and executor use a buildx builder `perry-dev` (driver docker-container) with the cache in `/ws/cache/buildkit/<name>`, and `--load`. workspace-dev uses the builder `default`, because a docker-container builder cannot read the local base image `perry-workspace:<tag>`. `--push` runs `docker tag` and `docker push`, so the insecure-registry setting of dockerd applies (no buildkitd config needed).
- `scripts/dev/registry-gc.sh [--keep N] [--registry H] [--container C] [--no-gc] [--dry-run]`. It orders the `dev-*` tags by the `created` time of the image config, deletes older manifests by digest and then runs `registry garbage-collect --delete-untagged`.
- Docs: `deploy/README.md` section 1b, `docs/release.md` ("Dev builds are not releases").

### Tests and checks

- Unit tests: wire tests for `build` (new and old JSON), the runner build id, the version endpoint (`build` is the id of the server binary), the runtime env and network with and without a registry, the env override of `dev_registry`, the settings pane build id.
- `bash -n` and `shellcheck` pass on the new scripts and on the lines that I changed in `setup.sh` and `entrypoint.sh`. `shellcheck` still reports three old notes in `setup.sh` (SC2166) and `entrypoint.sh` (SC2034, SC2329). I did not change them.
- Throwaway stack `wi113` (own env file, network `wi113-net`, registry on 5150): `setup.sh --dev` wrote the expected `compose.env`. `docker compose up -d registry` started it. A privileged container from `perry-workspace:dev` with the new `entrypoint.sh` mounted showed `perry-registry:5000` in `Insecure Registries` and pushed an image to the registry. In the same container, `scripts/dev/images.sh --push --tag t1 --image workspace` built the workspace image (BuildKit cache written to `/ws/cache/buildkit/workspace`) and pushed it. The host pulled `localhost:5150/perry-workspace:t1`, and the runner binary in it has the build id `0.0.1+nogit`. `registry-gc.sh` (7 dev tags, one shared manifest, one non-dev tag) deleted only the two oldest tags that no kept tag shares, and the garbage collection ran. I removed all `wi113-*` containers, the network, the volume and the images afterwards.
- I did not build the server, executor and workspace-dev images in the test container (long builds). The command line of the three is in the dry run only. The orchestrator check below covers them.

- `scripts/check-all.sh` passed on macOS (the host of this work) after the merge of `main`. The first run had one known flaky test (`a_one_mebibyte_single_line_draws_in_wrap_mode`) and a real compile error in a test that I fixed. I did not run it on Linux and Windows (no `run_on` tool in this session): the orchestrator must do that.

### Review

A codex review found four points. I fixed one: `registry-gc.sh` now reads the repository and tag lists before it deletes, and stops on an error. I tested the scripts with the macOS bash 3.2 (empty arrays are not a problem in the two scripts). The note about an old workspace container is in "What I did not do". The dirty flag of the build id looks at `crates`, `build`, `Cargo.toml` and `Cargo.lock` only: a change in `ui/`, `docker/`, `deploy/` or `scripts/` alone does not make a `cargo build` id dirty (a watch on `ui/` would also watch `ui/target`). The image builds of `scripts/dev/images.sh` use the dirty flag of the whole tree.

### What I did not do

- No change to a running stack, no push, no tag, no image publication.
- A workspace container that exists before the server gets `PERRY_DEV_REGISTRY` does not get the variable. The user must use "Recreate". I did not add an env comparison to the image check.
- `registry-gc.sh` cannot run the garbage collection from a workspace container (it has its own Docker). It then prints the host command.
- `docker compose --profile X` (for example in `deploy/executor.sh`) ignores `COMPOSE_PROFILES`. The script `executor.sh` only starts one service, so this is harmless. It is in the README.
- `setup.sh --dev` does nothing on an existing `.generated` directory (old behaviour of the script). The README gives the three lines to add by hand.

### Orchestrator: live acceptance steps

1. Add the three lines to `deploy/.generated/compose.env` of the live stack (`COMPOSE_PROFILES=dev`, `PERRY_DEV_REGISTRY=perry-registry:5000`, `PERRY_DEPLOY_DIR=<absolute path of deploy>`). Keep the other lines. Also add `PERRY_REGISTRY_IMAGE=registry:3.0.0` if you like (it is the default).
2. Check that port 5050 is free on the host. Then run `docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env up -d`. This starts `registry` and recreates `perry-server` (new env). It is a server redeploy: do it only with the server image of this branch (build it first: `scripts/dev/images.sh --image server` on the host, then `PERRY_SERVER_IMAGE=perry-server:dev-latest` in `compose.env`).
3. Recreate the dev workspace (Settings > Workspace > General > Recreate), so that its container has `PERRY_DEV_REGISTRY`. In that container: `docker info | grep -A2 Insecure` must show `perry-registry:5000`.
4. In the workspace container: `scripts/dev/images.sh --push`. Then on the host: `curl -s localhost:5050/v2/_catalog` lists the four `perry-*` repositories. Then `docker pull localhost:5050/perry-server:<tag>` works.
5. `curl -s https://perry.192-0-2-10.sslip.io:9443/api/v1/version` has `build`. Settings > Instance shows "Server build ...".
6. `scripts/dev/registry-gc.sh --registry localhost:5050 --dry-run` on the host. Then without `--dry-run`.

### The user must test

- The text "Server build ..." under the header of Settings > Instance, in the desktop app and in the web app (I tested it in a unit test only).
- A full `scripts/dev/images.sh --push` run in the dev workspace: time, disk use and the cache on the second run.

### Orchestrator live check (2026-12-01)

1. `compose.env` of the live stack got `COMPOSE_PROFILES=dev`, `PERRY_DEV_REGISTRY=perry-registry:5000` and `PERRY_DEPLOY_DIR`. `docker compose ... up -d --build perry-server registry` started `perry-registry-1` on `127.0.0.1:5050`.
2. `/api/v1/version` has `build`. It was `0.0.1+unknown`, because `deploy/compose.build.yaml` did not pass `PERRY_BUILD_ID`. Fixed in `dced907` (the overlay passes `PERRY_BUILD_ID` when it is set).
3. After a recreate, the Demo workspace container had `PERRY_DEV_REGISTRY`, but its dockerd did not trust the registry: the workspace image was older than this item. After a rebuild of `perry-workspace:dev` from `main` and a second recreate, `docker info` lists `perry-registry:5000` as an insecure registry.
4. In the workspace container (a clone of `main` at `dced907` in `/ws/tmp/perry-dev-1`), `scripts/dev/images.sh --push` built and pushed `perry-workspace`, `perry-server`, `perry-executor` and `perry-workspace-dev` with the tag `dev-dced907`. Cold run: 1344 s (22 min). The Docker volume of the workspace grew by about 20 GB (36 GB to 56 GB).
5. On the host, `curl localhost:5050/v2/_catalog` lists the four repositories, and `docker pull localhost:5050/perry-server:dev-dced907` works (156 MB).
6. Not done: the warm second run, and `registry-gc.sh`.

## Follow-ups

- Compare `PERRY_DEV_REGISTRY` of an existing workspace container in the image check, and recreate an idle container when it differs.
- WI-114 (health check) can read the build id of the runner from the hello (`ClientEvent::Connected.build`).
- A GC mode that works from a workspace container (for example a small helper service in the registry compose project).
- Make the old shellcheck notes in `setup.sh` and `entrypoint.sh` clean.
