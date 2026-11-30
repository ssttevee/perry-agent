# WI-094: Windows executor terminal shows no output

- Status: done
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

### Diagnosis

I could not run code on Windows. The diagnosis comes from the source of portable-pty 0.9 and from a codex design review. The cause is not proven yet.

- Most likely cause: portable-pty creates the ConPTY with `PSUEDOCONSOLE_INHERIT_CURSOR` (`win/psuedocon.rs:83`). With this flag ConPTY sends a cursor position query (`ESC [ 6 n`) at start and waits for an answer. Nothing answered it. The shell banner then never appears. This is a known ConPTY behaviour that terminal programs (for example wezterm) must handle.
- In the browser case, the browser terminal could answer the query, but only after it got output. ConPTY holds the output until the answer comes. So a deadlock is possible.
- Other causes that I checked and found unlikely: the order of spawn, reader and writer, and dropping the slave. In portable-pty the master and the slave share one handle, so dropping the slave does not close the ConPTY.

### What I changed

- `terminal.rs`: new `spawn_pty` (shared by `Terminals::open` and `pty-check`) and `read_output` (shared read loop). `spawn_pty` takes the reader and the writer before the shell starts.
- On Windows only, the read loop finds the first `ESC [ 6 n` in the output (also when two reads split it), removes it from the stream, and writes the answer `ESC [ 1 ; 1 R` to the PTY. Unix is not changed: `cfg!(windows)` switches it off.
- Debug logs: open (program, args, cwd, size), first output, end of output or read error, each input write, shell exit.
- New hidden command `perry-executor pty-check [--seconds N]` in `pty_check.rs`.
- `docs/executors.md`: new section 8 "Troubleshooting".
- Tests: the filter (whole, split, other sequences), the reply switch, the marker check, and a Unix test that runs `pty-check` on `/bin/sh`.
- A codex review found three problems. I fixed all: a full input queue could drop the reply, the browser could answer the query a second time, and `pty-check` could count the echo of its own input.

### What I did not do

- I did not compile or run for Windows. No Windows target is installed (installed: `aarch64-apple-darwin`, Linux aarch64/armv7 targets, wasm32). The Windows-only code is small (`cfg!(windows)` is a normal `if`, so it compiles on every platform and the unit tests cover it).
- I did not change the portable-pty backend, and did not touch the live stack or the test executor.

### `pty-check` on macOS

`RUST_LOG=perry_executor=debug cargo run -p perry-executor -- pty-check` (shortened):

```
pty-check: /bin/zsh ["-l"] in <repo>
DEBUG perry_executor::terminal: open a terminal program=/bin/zsh args=["-l"] cwd=<repo> cols=80 rows=24
[ 1027 ms] write echo perry-pty-ok\r
[ 1027 ms] read 19 byte(s): echo perry-pty-ok\r\n
[ 1161 ms] read 118 byte(s): perry-pty-ok\r\n\x1b[1m\x1b[7m%\x1b[27m ...
DEBUG perry_executor::terminal: terminal output ended
result: 439 byte(s) read, perry-pty-ok found: yes, shell still running (killed by the check)
```

### Commands for the user on Windows (PowerShell)

Run them in the repository, on the branch `ssttevee/fix-windows-terminal-output`. Stop a running executor first.

```powershell
git fetch; git switch ssttevee/fix-windows-terminal-output
cargo build --release -p perry-executor

# 1. Test the terminal without a server. Run it in a folder, for example the checkout root.
.\target\release\perry-executor.exe pty-check --seconds 8

# 2. Run the executor with debug logs.
$env:RUST_LOG = "perry_executor=debug"
.\target\release\perry-executor.exe run 2>&1 | Tee-Object -FilePath perry-executor.log
```

Then open a terminal in the browser. Send the output of step 1 and the lines of `perry-executor.log` with `terminal` in them if the terminal is still empty.

How to read the result of step 1:

- `answered a cursor query` and `perry-pty-ok found: yes`: the fix works.
- `0 byte(s) read` and no `answered a cursor query`: the cause is something else (see the follow-ups).
- `perry-pty-ok found: no` with bytes: the shell starts but it does not read the input.

### Orchestrator check (2026-11-30)

- The user ran the new build on Windows 11 (build 26200). `pty-check` printed `answered a cursor query`, then the cmd banner, the prompt and `perry-pty-ok`. So the ConPTY cursor query was the cause, and the fix works.
- The result line said `perry-pty-ok found: no`. ConPTY writes `\x1b[?25lperry-pty-ok\x1b[7;1H<prompt>`: a cursor move, not `\r\n`, ends the line. I changed `marker_on_own_line` so that an escape sequence counts as a line break, and added this output as a test.
- Chrome: "Terminal on windows" shows the banner and the prompt. `ver & cd & dir /b` gave the right output in the checkout.
- In PowerShell 5, `2>&1` shows each log line as a `NativeCommandError`. `docs/executors.md` now uses `cmd /c "... 2>&1"`.

## Follow-ups

- Run the Windows test above. If `pty-check` still shows no output, the next steps are: try `PSEUDOCONSOLE_INHERIT_CURSOR` off with a patch of portable-pty (a local `[patch]` needs a root `Cargo.toml` change), and compare a clean environment without `TERM` and `COLORTERM`.
- Add a CI-like Windows build check when a Windows target or runner is available.
