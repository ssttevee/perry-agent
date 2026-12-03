# WI-131: Dev tools from mise.toml

- Status: in-progress
- Wave: 41
- Depends on: 121
- Path: `mise.toml`, `scripts/check-all.sh`, `scripts/dev/`, `crates/perry-executor/src/` (doctor), `docker/workspace-dev/Dockerfile`, `docs/executors.md`, `docs/dev-with-perry.md`
- Branch: `ssttevee/mise-dev-tools`

## Goal

A machine that builds Perry (a dev executor, a dev workspace image, a laptop) gets the same tool versions from one file. Today each machine installs Zig, Node, shellcheck and actionlint by hand, and a service often does not find Zig on its `PATH`.

mise (https://mise.jdx.dev) installs tools per user, from a `mise.toml` in the repository, on Linux, macOS and Windows. It does not install C libraries or headers. Those stay with the OS package manager.

## Scope

1. Add `mise.toml` at the repository root: Zig 0.17.0, Node 22, shellcheck and actionlint, with exact versions. Rust stays in `rust-toolchain.toml` and `ui/rust-toolchain.toml` (rustup installs the toolchains).
2. `scripts/check-all.sh`: when `mise` is on the `PATH`, run `mise install` and run the steps with the tools of `mise.toml` (for example `mise exec --` or `eval "$(mise env)"`). Without mise, the script works as before. Print which source each tool came from in the header of the output. This must also work in Git Bash on Windows.
3. `perry-executor doctor --dev`:
   - Accept the tools of mise. When `mise.toml` is not in the current directory, say how to check (`mise which zig`) instead of a false `FIX`.
   - On Linux, check the system libraries of the UI build with `pkg-config --exists` (fontconfig, wayland-client, xkbcommon, xkbcommon-x11, x11-xcb, xcb, alsa, vulkan) and `clang`. Give the apt command in the fix line.
4. Add `scripts/dev/linux-deps.sh`: it prints or runs (`--install`, with sudo) the apt command for the system packages. Use the list of `docker/workspace-dev/Dockerfile` and `.github/workflows/ci.yml`. Keep the three lists the same (one source, or a test that compares them).
5. `docker/workspace-dev/Dockerfile`: install the tools of `mise.toml` with mise, if this keeps the image build simple and cached. If it does not, keep the current steps and add a test or a check that the versions agree with `mise.toml`. Write the choice in the log.
6. Docs: `docs/executors.md` ("Executors for Perry development": mise first, then the OS packages) and `docs/dev-with-perry.md`.

## Out of scope

- CI workflows, unless a small change is needed to keep `ci.yml` and `linux-deps.sh` the same.
- Installing mise on the real executors. The orchestrator does this after the merge.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux with and without mise. The orchestrator runs it on macOS and Windows.
- `doctor --dev` tests cover the mise case and the missing library case.

## Log

## Follow-ups
