# WI-089: perry-executor: enroll, connect, sync, exec, terminals

- Status: done
- Wave: 24
- Depends on: 087
- Path: `crates/perry-executor`, `docker/executor/`
- Branch: `ssttevee/implement-perry-executor`

## Goal

The executor program. See `docs/design-v6.md` sections 4.2 to 4.4 and 6.1.

## Scope

- Commands: `enroll <url> --token T [--name N] [--root DIR]`, `run`, `prune`, `--version`. The config directory and the key file as in 4.2.
- Connection: WebSocket to `<url>/executor/connect` (http and https, ws and wss), the challenge and signature, capabilities, reconnect with backoff, ping.
- Checkouts: one git repository for each (workspace, session) under the root; apply bundles (`git bundle verify`, `git fetch <bundle> <snapshot>`), check out the snapshot and keep ignored files, write forced files with mode 0600 (on Windows, plain files).
- Exec: the login shell (Unix) or the configured shell (Windows), the timeout, streamed output with `seq`, cancel (process group on Unix, job object or kill tree on Windows), `.perry-exec/last.log`.
- Sync back: commit the tracked changes as a child of the snapshot (a temporary index), make a bundle, send it in chunks.
- Terminals with `portable-pty` in the checkout.
- `checkout_remove` and `prune`.
- Portable code: it must build on Linux and macOS, and compile for Windows where possible (cfg for the Unix parts). Use only `perry-protocol` and plain `git` commands (no libgit2).
- `docker/executor/Dockerfile`: Debian slim with git, `build-essential`, curl, and the executor binary (multi-stage build). The entrypoint enrolls once when `PERRY_EXECUTOR_TOKEN` is set and no key exists, then runs. The key lives in a volume.

## Acceptance criteria

- Tests with a fake server (in-process WebSocket server): enroll, the signature, a bundle apply, an exec with output, a timeout, a cancel, forced files, sync back, terminal open and input.
- `cargo build -p perry-executor` works on this Mac natively. Write the result of a Windows check in the log.
- `scripts/check-all.sh` passes.

## Log

- Plan (codex design child): modules `config`, `enroll`, `connection`, `checkout`, `forced_files`, `exec`, `terminal`, `cleanup`. One lock for each checkout. Bundle apply: `git bundle verify`, `git fetch`, `git reset --hard`, `git clean -fd` (ignored files stay), `git checkout --detach`. Forced files: `openat` with `NOFOLLOW` through each parent (rustix). Sync back: a temporary index, `commit-tree`, `git bundle create`. A new process group for each exec. Hooks off with `core.hooksPath`. I took all of it.
- Done: the crate `perry-executor` (lib and bin). Modules: `config` (config dir, `config.toml`, key file with mode 0600), `enroll` (key pair and the `POST /api/v1/executors/enroll` call with `reqwest`), `tls` (system roots, `--ca-cert`, hidden `--insecure`), `urls`, `caps`, `conn` (handshake, message loop, dispatch), `runtime` (connect, backoff with jitter), `checkouts` (queue and use marker), `git`, `job` (one exec), `exec` (the command), `forced_files`, `terminal`, `prune`.
- Commands: `enroll <url> --token T [--name N] [--root DIR] [--shell S] [--ca-cert F]`, `run`, `prune [--older-than-days N] [--all] [--dry-run]`, `--version`. `PERRY_EXECUTOR_TOKEN`, `PERRY_EXECUTOR_NAME` and `PERRY_EXECUTOR_CA_CERT` also set the options. `enroll` saves the CA path in `config.toml`, so `run` uses it. The default root is the config directory, so the checkouts are in `<config dir>/checkouts/<workspace>/<session>/`.
- Checkout: a normal repository at `<checkout>/.git`. Each git command sets `GIT_DIR` and `GIT_WORK_TREE`, removes inherited `GIT_*` variables, turns off the global and system config and the hooks, and sets `gc.auto=0`. Apply: `git bundle verify`, `git bundle list-heads` (to find the ref of the snapshot), `git fetch`, then `git checkout --force --detach`, `git reset --hard` and `git clean -ffd -e .perry-exec/`. Ignored files stay. The refs `refs/perry/snapshot` and `refs/perry/previous` keep the last two snapshots, because the previous one is the base of the next incremental bundle. The bundle from the home runner must have a ref name for the snapshot (a bundle with a bare commit id has no ref); WI-090 uses `refs/perry/snapshots/<session>/<n>`.
- Exec: `$SHELL -lc` (else `/bin/bash` or `/bin/sh`) in its own process group, killed with `killpg` on timeout, cancel and connection loss. Stdout and stderr share one pipe, so the order is the real order. `seq` is the byte offset. The same bytes go to `.perry-exec/last.log`. Execs of one checkout run in the order of arrival (the queue place is taken when `exec_start` arrives; a queued exec receives its bundle while it waits). `snapshot_applied` is `true` also when the command fails. A background process that keeps the output pipe open is killed one second after the shell ends.
- Sync back: temporary index (`read-tree`, `add -u`, `write-tree`), `commit-tree` as child of the snapshot, `git bundle create` with `^snapshot`, then `exec_exit` and the chunks. No result for a timeout, a cancel or no change.
- Forced files (WI-087 follow-up): `forced_files::write_forced_file` walks the path with `openat` and `O_NOFOLLOW` (rustix, safe API), makes parents with `mkdirat`, creates the file with `O_EXCL|O_NOFOLLOW` and mode 0600, and replaces only an existing regular file. A link in a parent or at the file, or a directory in place of the file, gives `invalid_forced_file`. The paths are checked with `forced_path_is_valid` and the sizes against `MAX_FORCED_FILES_BYTES` before anything changes. Tests: parent link, final link, dangling link, directory, bad paths, and through the executor (the command makes the links).
- Terminals: `portable-pty`, `$SHELL -l` in the checkout, 512 KiB replay buffer, live output only after the first `terminal_subscribe` (the replay is sent under the buffer lock, so the offsets continue without a gap). The terminals are killed without a message when the connection ends. `terminal_list` answers an empty list (as WI-087 says). `checkout_remove` ends the terminals of the session with the reason `session_archived`.
- Docker: `docker/executor/Dockerfile` (multi-stage, Debian bookworm slim, git, build-essential, curl, ca-certificates, procps, tini, user `perry`, volume `/data`), `entrypoint.sh` (enrolls once, then runs) and a README. The image built (429 MB). I checked `--version`, the missing-URL and missing-token messages, git 2.39.5 and `cc`. I did not change the compose stack. I removed the test image and ran `docker builder prune -f`.
- Windows: `rustup target list --installed` has no Windows target, so I did not run `cargo check --target x86_64-pc-windows-msvc` (told not to install it). I kept the Unix parts behind `cfg(unix)`: `nix` and `rustix` are `cfg(unix)` dependencies, process groups and `killpg` are in `cfg(unix)` blocks, and the integration tests are `cfg(unix)`. The `cfg(windows)` and `cfg(not(unix))` code (`cmd /C` with `raw_arg`, `taskkill /T /F`, the forced-file fallback with `symlink_metadata`, the shell from config) was written and read but never compiled. WI-092 or the user must run the Windows check first.
- Dependencies: `reqwest` (already in the lock, for enroll) instead of `ureq`; `rustls` with the `ring` provider and `rustls-native-certs` for the WebSocket TLS (`tokio-tungstenite` 0.30 with a `Connector::Rustls`); `ed25519-dalek` 3.0 with the key made from `getrandom`. `Cargo.lock` changed (new crate entries only).
- Protocol: no change in `crates/perry-protocol`.
- Review (codex review child): eight findings. Fixed: (high) a `.perry-exec` link in a snapshot let the log and the marker go through the link, now `ensure_control_dir` replaces a link or file with a real directory (test added); (medium) `checkout_remove` dropped the lock entry, so a new exec could run beside a queued one, now the entry stays; (medium) the output forwarder could send output after `exec_exit`, now it is aborted; (medium) a cancel did not stop `git` in apply and sync back, now both race against the cancel (git stops when its future is dropped). Not fixed, on purpose: (high) `.git` in the checkout is writable by commands, so a command can plant a `filter` in `.git/config` that a later `.gitattributes` runs; the command already runs as the executor user, so it gains nothing, and a git directory outside the checkout would break `git` in build scripts; (high) the Windows forced-file write has a race between the check and the write, which needs handle based APIs that need `unsafe` or a new crate; (medium) `terminal_list` is empty by the WI-087 rule; (medium) the queues for bundle chunks and for output are unbounded, so a very fast server and a slow disk could use much memory.
- Checks: `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test -p perry-executor` pass (12 unit tests, 19 integration tests with a fake in-process HTTP and WebSocket server and local git repositories with their own identity). `GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true scripts/check-all.sh` passes (root and `ui/`). `main` had no new commits, so the merge changed nothing.
- Not done: no live check on this Mac or in Docker against the real server (WI-092). No TLS test (no wss test with a local CA; the code builds the config but no test covers `--ca-cert` or `--insecure`). No `launchd` file. No shallow first bundle.

## Follow-ups

- WI-092: run `cargo check -p perry-executor --target x86_64-pc-windows-msvc` where the target exists, and write `docs/executors.md` (Windows install, the shell setting, `--ca-cert`). Test wss with the local CA.
- Windows: write forced files with a handle based API that rejects reparse points (a crate such as `cap-std`, or `windows-sys` in a small `unsafe` module that the lint allows only there).
- Bound the queues for bundle chunks and output (apply back pressure or close the connection when a queue is full).
- `perry-executor prune` refuses while `run` holds the lock. A prune over the connection (server request) or a `--force` would help for Docker.
- A test for `--ca-cert` and `--insecure` with a self-signed server.
