# WI-102: Multi-arch OCI images on ghcr.io

- Status: done
- Wave: 30
- Depends on: —
- Path: `docker/`, `scripts/release/images.sh`, `.github/workflows/images.yml`
- Branch: ssttevee/multi-arch-oci-images

## Goal

See `docs/design-v7.md` sections 2 and 4. Build `perry-server`, `perry-runner` and `perry-executor` for `linux/amd64` and `linux/arm64` and publish them to `ghcr.io/ssttevee/` with the tags `<version>`, `<major>.<minor>` and `latest`.

## Scope

- Check that each Dockerfile builds on amd64 and arm64 (for example arch-specific downloads with checksums, like the zig download of the server image). Add OCI labels (`source`, `version`, `revision`, `licenses`, `title`, `description`).
- `scripts/release/images.sh`: build one image for one platform, or all, with `docker buildx`. Options: the version, the platform, push or load, the registry prefix. It must work locally without a push.
- `.github/workflows/images.yml` (`workflow_call` and `workflow_dispatch`): a matrix of image x platform on native runners (`ubuntu-24.04` and `ubuntu-24.04-arm`), push by digest, then a merge job that makes the manifest list and the tags. Use `GITHUB_TOKEN` with `packages: write`. Use the GitHub Actions cache for BuildKit. A dispatch input `push: false` builds without a push.
- The server image: the web client is in the image (as today). Keep the `CACHE_SUFFIX` build argument.
- Do not push images. Do not make tags.

## Acceptance criteria

- Local build of all three images for `linux/arm64` passes. Build one image (the executor, the smallest) for `linux/amd64` with QEMU to show that the Dockerfile is portable, or write in the log why that is not possible.
- `actionlint` (installed in a local directory) passes for the workflow.
- The log has the commands to build the images by hand.
- `scripts/check-all.sh` passes.

## Log

What I did:

- Added OCI labels to the three Dockerfiles: `title`, `description`, `source`, `licenses`, `version`, `revision` and `created`. The build arguments are `VERSION`, `REVISION` and `CREATED`. They sit at the end of the runtime stage, so they do not break the layer cache.
- Added `TARGETARCH` to the BuildKit cache ids of the target and tools directories. A cache of one architecture can no longer reach a build of the other architecture (for example the host tools in `ui/web/.tools`). `CACHE_SUFFIX` is unchanged.
- Added `ui/web/.tools` to `.dockerignore`.
- Checked the portability. The server image downloads zig with one SHA-256 sum for each architecture (it was already so). The runner uses `dpkg --print-architecture` for the Docker apt repository. The executor has no architecture-specific step. No change was needed.
- Added `scripts/release/images.sh`. It builds one or more images for one platform with `docker buildx`. See `--help`. Modes: `--load` (default, one platform), `--push` (tags `<version>`, `<major>.<minor>` and `latest`), `--push --digest-file DIR` (push by digest, for CI) and `--merge DIR` (make the manifest list and the tags from the digest files). A pre-release version gets no short tag and no `latest`. `--dry-run` prints the commands.
- Added `.github/workflows/images.yml` (`workflow_call` and `workflow_dispatch`, inputs `version` and `push`). The build matrix is image x platform on `ubuntu-24.04` and `ubuntu-24.04-arm`. Each job pushes by digest and uploads the digest. The merge jobs make the manifest lists with the three tags. The GitHub Actions cache has one scope for each image and architecture. The jobs use `GITHUB_TOKEN` with `packages: write`. With `push: false` the jobs build only and make no login.

Commands to build by hand (run them from any directory in the checkout):

```
scripts/release/images.sh --image executor --platform linux/arm64 --tag-suffix -test   # one image, loaded
scripts/release/images.sh --platform linux/arm64 --tag-suffix -test                    # all three
scripts/release/images.sh --push --platform linux/amd64,linux/arm64                    # push (needs a registry login and a builder that can do both platforms)
```

The local tag is `ghcr.io/ssttevee/perry-<image>:<version><suffix>`. Use `--registry` for another prefix.

Test results (Mac arm64, OrbStack):

- All three images built for `linux/arm64` with `--load`. Sizes: server 155 MB, runner 1.62 GB, executor 429 MB. The binaries run: `perry-server 0.0.1`, `perry-runner 0.0.1`, pi 1.7.0 and Docker 29.10.1 in the runner image (aarch64). The labels show the right values.
- The executor image built for `linux/amd64` with QEMU (the Rust build ran in emulation) and `perry-executor --version` runs: `perry-executor 0.0.1`. So the Dockerfile is portable. I did not build the server and runner images for amd64: the emulated Rust and wasm builds are too slow. CI builds them on a native amd64 runner.
- `actionlint` passes for the workflow. It is the Homebrew `actionlint` that was already on this Mac.
- `scripts/check-all.sh` passes after the merge of `main` (the flaky test `manage_servers_keeps_the_workspace_and_instance_groups` failed in the first run and passed in the second).
- A codex review found three problems. I fixed all three: the merge step needs both digest files, a version with `+` is refused, and the workflow inspects the tag of the real version.

What I did not do:

- I did not push images, make tags or run the workflow. I could not test the push-by-digest and merge steps against a registry. The `--digest-file` code reads `containerimage.digest` from the buildx metadata file. Check it in the first CI run.
- I did not build the server and runner images for amd64.
- I did not use the `docker-container` builder for a multi-platform build.

What the orchestrator must check:

- Run `images.yml` once by hand with `push: false`, and then with `push: true` on a test version. Check that `docker buildx imagetools inspect ghcr.io/ssttevee/perry-<image>:<version>` shows both platforms.
- The ghcr.io packages are private at first. The user must make them public in the package settings and link them to the repository.
- The GitHub Actions cache does not keep the BuildKit cache mounts (the Cargo registry and target directories). The CI builds are cold builds. A registry cache is a possible follow-up.
- The server image build needs much disk space. The workflow frees space on the runner first. Watch the first run.

What the user must test:

- Linux (amd64): pull the three images from ghcr.io and start the stack from `deploy/` with them. Check that a workspace container starts (it needs the privileged mode).
- Linux or macOS (arm64): the same check on arm64.
- Windows: the images are for Linux only. Docker Desktop with WSL 2 runs the amd64 images. Test the executor image there.

## Follow-ups

- Use a registry cache (`type=registry`) for BuildKit to speed up CI.
- WI-105: `deploy/` should use `ghcr.io/ssttevee/perry-*:${PERRY_VERSION}`.
- WI-108: call `images.yml` from `release.yml` with the tag version.
