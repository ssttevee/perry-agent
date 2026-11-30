# WI-094: Windows executor terminal shows no output

- Status: in-progress
- Wave: 26
- Depends on: 092
- Path: `crates/perry-executor`, `docs/executors.md`
- Branch: ssttevee/fix-windows-terminal-output

## Goal

A real Windows executor (Windows 11 build 26200, x86_64, shell `cmd`, Git for Windows 2.54) works for `run_on`: the snapshot, the command (`ver && cd && ... && type hello.c`) and `sync_back` all passed. But "Terminal on windows" shows nothing:

- `POST /sessions/{id}/terminals` with the Windows executor made the terminal. The list shows it with `exited: false`.
- The browser sends `terminal_input` frames for each key. No `terminal_output` (or replay) frame comes back, not even the `cmd` banner.
- Terminals on the Linux and macOS executors work through the same server path. So the fault is most likely in `crates/perry-executor/src/terminal.rs` on Windows (portable-pty 0.9, ConPTY), or in how the executor sends that output.

The orchestrator cannot run code on the Windows machine. The user can build and run commands there.

## Scope

1. Diagnose. Look at `terminal.rs`, `exec.rs` (`ShellSpec::terminal_command`, on Windows the terminal runs `cmd` with no args), `conn.rs` and the portable-pty 0.9 ConPTY source in `~/.cargo/registry`. Search for known portable-pty or ConPTY problems with no output (for example a DSR `ESC[6n` query that waits for an answer, the order of `try_clone_reader` / `take_writer` / spawn / dropping the slave, or a reader that blocks).
2. Add `tracing` debug logs in the terminal path: open (program, args, cwd, size), the first read (byte count), the read end or error, input writes, the shell exit.
3. Add a hidden subcommand `perry-executor pty-check` that runs the same code as `Terminals::open` (share the code, do not copy it) without a server. It starts the terminal shell in the current directory, prints each output chunk as escaped text for some seconds, writes `echo perry-pty-ok` and Enter after one second, and at the end prints a short result: the bytes read, whether `perry-pty-ok` came back, and the exit state. It must also work on macOS and Linux.
4. Fix the most likely cause if the diagnosis finds one. Make sure that it does not break macOS and Linux terminals.
5. `docs/executors.md`: add a short "Troubleshooting" part with `pty-check` and `RUST_LOG=perry_executor=debug`.

## Acceptance criteria

- `pty-check` works on macOS (show its output in the log).
- If you can, run `cargo check -p perry-executor --target x86_64-pc-windows-msvc` or `x86_64-pc-windows-gnu`, but only if the target is already installed. Do not install a target or a global tool. If it is not installed, say so in the log.
- `scripts/check-all.sh` passes.
- The log gives the exact commands that the user runs on Windows (PowerShell) to rebuild, run `pty-check`, and run the executor with debug logs.

## Log

## Follow-ups
