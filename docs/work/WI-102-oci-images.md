# WI-102: Multi-arch OCI images on ghcr.io

- Status: in-progress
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

## Follow-ups
