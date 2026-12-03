# WI-131: Dev tools from mise.toml

- Status: done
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

What I did:

- Added `mise.toml`: Zig 0.17.0, Node 22.22.2, shellcheck 0.11.0 and actionlint 1.7.12. shellcheck and actionlint use the explicit aqua names, so that mise needs no asdf plugin on Windows. Rust stays with rustup.
- `scripts/check-all.sh`: when `mise` is on the `PATH`, it runs `mise trust`, `mise install` and `eval "$(mise env --shell bash)"`. A failure is the step `mise: install tools`, and the other steps still run. The header `Tools` shows the version, the path and the source (`mise`, `PATH` or `ZIG variable`) of zig, node, shellcheck, actionlint, cargo and rustup. `PERRY_NO_MISE=1` ignores mise. A `ZIG` that you set wins. A new step `dev: tools test` runs `scripts/dev/tests/dev-tools.test.sh`.
- `perry-executor doctor --dev`: Zig and Node can come from `mise exec` (the line says `(from mise)`). Outside a checkout, with mise and without the tool on the `PATH`, the line is a new state `NOTE` that does not fail and says `mise which zig`. In a checkout, a failed `mise exec` is a `FIX` (`mise trust`, `mise install`), as `check-all.sh` fails then too, except when `ZIG` overrides mise. On Linux it checks the eight pkg-config modules and `clang` with one `sh -c` probe, and the fix line has the apt command. A missing `pkg-config` is a separate message.
- `scripts/dev/linux-deps.sh` is the one list of apt packages (print, `--install`, `--packages`). `ci.yml` and the workspace-dev Dockerfile call it. A Rust test keeps the list of `doctor.rs` equal to the script. The shell test checks print mode, install arguments and wrong options with a fake `sudo` and `apt-get`.
- Dockerfile choice: I kept the install steps and did not use mise in the image. Each tool keeps its own cached layer and its SHA-256 check. I removed shellcheck from apt and install it from the release (with a SHA-256), so that its version is exact. A late layer compares Zig, actionlint, shellcheck and the Node major version (from the base image) with `mise.toml`, and the build fails when they differ. The shell test compares the build args with `mise.toml` without a build.
- Docs: `docs/executors.md` (mise first, the service PATH, the OS packages, `NOTE`), `docs/dev-with-perry.md` and `docker/workspace-dev/README.md`.
- Review (codex): I fixed two findings (a failed `mise exec` now fails doctor; the header shows a `ZIG` override). I did not change the quoting of `ZIG` in the doctor probe: this code is old, and bash keeps a backslash in double quotes before an ordinary character.

Checks on macOS (Apple silicon): `scripts/check-all.sh` passes with mise on the `PATH` and without it, after the merge of `main`. In the first run with mise, `removes_only_old_checkouts` failed (known flaky) and passed in the next run. mise was in a local directory. I did not run the script on Linux or Windows. The Dockerfile was not built (no local image build).

What I did not do:

- No run on Linux, so the Linux probe is tested with fake programs and a real `sh` only, and `linux-deps.sh --install` is tested with fakes.
- No test with native Windows mise in Git Bash. I could not check `mise env --shell bash` or the aqua artifacts on Windows.
- No change to `desktop.yml` (it has no apt list).

What the orchestrator must check:

- Run `scripts/check-all.sh` on Linux, macOS and Windows, with and without mise. On Windows, check that the `Tools` header and the `mise: install tools` step work in Git Bash (path form of `mise env`), and that all four tools install (zig, node, aqua shellcheck, aqua actionlint).
- Build the image once (`scripts/dev/images.sh --image workspace-dev`). The version check layer and the shellcheck SHA-256 values are not tested by a build yet.
- Install mise on the real executors and run `doctor --dev` there. A service needs the `mise` program on its `PATH` (see "The service PATH" in `docs/executors.md`).

## Follow-ups

- Use `mise` in the Dockerfile if the image build gets simpler (one install step), and remove the three version args.
- Check `mise.toml` and the Zig version of `desktop.yml` against each other in `dev-tools.test.sh` (only `ci.yml` is compared now).
- Let `doctor --dev` check shellcheck and actionlint (they are not needed to build Perry).
