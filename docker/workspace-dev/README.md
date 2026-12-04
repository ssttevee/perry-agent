# Dev workspace image

`perry-workspace-dev` is the workspace image plus the tools that build and test Perry (design v8, section 3). The release does not publish it.

## Build

Build the base image first. Then build this image on top of it, from the repository root:

```sh
docker build -f docker/runner/Dockerfile -t perry-workspace:dev .
docker build -f docker/workspace-dev/Dockerfile -t perry-workspace-dev:dev .
```

Use `--build-arg BASE_IMAGE=<image>` to build on another base. The build works for `arm64` and `amd64`. It takes about 6 minutes, because `sccache` and `cargo-zigbuild` compile from source. The image is about 3.7 GB.

## What is in it

- rustup in `/opt/rustup`. The `stable` toolchain is pinned to `RUST_STABLE_VERSION` (rustfmt, clippy, `wasm32-unknown-unknown`). The toolchain `1.100.0` is for `ui/`. Update both build args when the repository changes its pins.
- Zig `0.17.0`, `actionlint`, `shellcheck`, `cargo-zigbuild` and `sccache`. Zig, `actionlint` and `shellcheck` are checked with a SHA-256. The image does not use mise: each tool has its own cached layer. A last build step compares the versions of Zig, `actionlint`, `shellcheck` and the major version of Node with `mise.toml`, and the build fails when they differ. Change the build args and `mise.toml` together. The test `scripts/dev/tests/dev-tools.test.sh` compares the build args with `mise.toml` without a build.
- The Linux packages of the UI build and tests. The list is in `scripts/dev/linux-deps.sh`, which CI uses too.
- No cache variable. The image has the tools only. `PERRY_CACHE_DIR=/ws/cache` is on the data volume, so it stays after a recreate. Set `CARGO_HOME`, `SCCACHE_DIR`, `SCCACHE_CACHE_SIZE`, `RUSTC_WRAPPER` and `CARGO_INCREMENTAL` as environment settings of the workspace. `docs/dev-with-perry.md` has the values.

The runner runs pi as `root`, so the files that the agent writes belong to `root`, as the caches do.

## Use it

An instance admin sets the image of a workspace in Settings > Workspace > General, and then recreates the container. Set a CPU and memory limit at the same time (see `docs/concepts.md`).
