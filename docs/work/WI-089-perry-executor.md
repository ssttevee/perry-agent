# WI-089: perry-executor: enroll, connect, sync, exec, terminals

- Status: in-progress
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
