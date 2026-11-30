# WI-092: Stack, Linux executor image, docs and live checks

- Status: done
- Wave: 25
- Depends on: 088, 089, 090, 091
- Path: `deploy/`, `docs/executors.md`, `README.md`
- Branch: ssttevee/executor-stack-live-checks

## Goal

Put executors into the stack, write the docs, and check the whole flow live with a native macOS executor and a Linux executor in a container. See `docs/design-v6.md` section 8.

## Scope

- Compose: publish the private executor listener; a profile `executors` with the service `executor-linux` from `docker/executor/Dockerfile` (token from the env, key in a volume, connects to the server on the compose network).
- The proxy (Caddy) lets `/executor/connect` past Authelia.
- A helper script `deploy/executor.sh` (make an enrollment token through the API, start the Linux executor, print the macOS commands).
- `docs/executors.md`: what executors are, install on macOS (build, enroll, run, an optional launchd plist), Linux (Docker and native), Windows (build, enroll, run as a scheduled task or service, Git for Windows), the private listener with LAN or Tailscale, the security notes.
- Live checks: a native macOS executor and the Linux container both online in Settings > Instance > Runners; a Hello session runs `run_on` on both (`uname -a`, a small build, `sync_back` of a generated file, a forced `.env`); a terminal on each runner; revoke ends the connection.

## Acceptance criteria

- The live checks pass and the log has the commands and the results.
- `scripts/check-all.sh` passes.

## Log

- Plan (codex design child): Caddy needs no change, because Authelia is only the OIDC provider here and not a forward-auth gate. The server already lets `/executor/connect` and `POST /api/v1/executors/enroll` pass its own auth gate. The private listener serves only `/executor/connect`, so enrollment must use the public URL and `run` can use the private one. I took all of it: the entrypoint got `PERRY_EXECUTOR_CONNECT_URL`, which rewrites `server_url` in `config.toml` at each start.
- Done: `deploy/compose.yaml` (the server gets `PERRY_EXECUTOR_LISTEN`, default `0.0.0.0:7443`, published on `${PERRY_EXECUTOR_BIND_ADDR:-127.0.0.1}:${PERRY_EXECUTOR_PORT:-7443}`; the profile `executors` with `executor-linux`, volume `executor-linux-data`, the local CA mounted), a comment in `deploy/Caddyfile`, `deploy/executor.sh` (`token`, `linux`, `macos`, `status`), `docker/executor/entrypoint.sh`, `docs/executors.md`, links in `README.md` and `deploy/README.md`.
- Bug found and fixed in the live check: `sync_back` returned only changed tracked files, so a new generated file (`built-macos.txt`) did not come back. The tool text names code generators and lock files, so the executor now uses `git add -A` (new files that git does not ignore also come back). The test `sync_back_returns_changed_and_new_files_as_a_child_of_the_snapshot` checks it (ignored `target/` stays). I changed the doc comments in `perry-protocol`, `design-v6.md` and the `run_on` tool text to match. A command that makes a binary gives a binary in the worktree (`hello-macos`): the agent must delete or ignore such files.
- Review (codex review child), five findings, all fixed:
  - High: `executor.sh` put the admin cookie in the `curl` arguments. Now it goes to `curl -K -` on stdin.
  - Medium: `PERRY_EXECUTOR_LISTEN=` (empty) did not turn the listener off (`:-`). Now `-`. The docs say to keep port 7443 in the compose file.
  - Medium: `executor.sh linux` took an existing volume as proof of a key. Now it checks `/data/key` in the volume with the executor image.
  - Medium: a forced file (`.env`) that the home runner ignores with a rule that the checkout does not have (for example `.git/info/exclude`) could enter the result with `add -A`. Now the executor adds the forced paths to the `.git/info/exclude` of the checkout (test `sync_back_does_not_return_forced_files`).
  - Low: the runner name was not escaped in the JSON of `executor.sh`. Now the script accepts only letters, digits, dot, dash and underscore.
- Live checks (all passed). Setup: server, runner image and executor image built from this branch. `PERRY_EXECUTOR_BIND_ADDR=192.0.2.10` for the listener. The generated config is in `~/Documents/Projects/perry-agent/deploy/.generated`.
  - Tokens: `POST /api/v1/executors/enrollments` in the signed-in Chrome page.
  - macOS (native): `cargo build -p perry-executor --release`; `PERRY_EXECUTOR_HOME="$HOME/Library/Application Support/perry-executor-test" PERRY_EXECUTOR_TOKEN=<token> target/release/perry-executor enroll https://perry.192-0-2-10.sslip.io:9443 --name mac --ca-cert deploy/.generated/tls/ca.crt`, then `nohup target/release/perry-executor run`. This is wss through the public URL with the local CA. I also tested the private listener: `server_url = "http://192.0.2.10:7443"` in `config.toml` connected (then I put the public URL back).
  - Linux: `PERRY_GEN_DIR=... PERRY_EXECUTOR_TOKEN=<token> deploy/executor.sh linux linux`. It enrolled through the public URL (the Caddy alias on the stack network) and then connected through `http://perry-server:7443` (`config.toml` has that URL).
  - `GET /api/v1/executors`: `linux` (`os=linux`, `arch=aarch64`, `docker=false`) and `mac` (`os=macos`, `arch=aarch64`, `docker=true`), both online.
  - Hello session (worktree mode, local model): `list_runners` shows both. `run_on` with `os=macos` and `os=linux` in parallel gave `Darwin ... arm64` and `Linux ... aarch64`. A C build on both (`cc hello.c -o hello-OS && ./hello-OS > built-OS.txt`, `sync_back`): `built-macos.txt` has `apple`, `built-linux.txt` has `linux`, both came back into the worktree. A second round appended a line to both files and they came back again. Two parallel commands that wrote the same `regen.txt` gave one `came back` and one conflict, with the hint `git show refs/perry/results/<session>/last:<path>`. The merge works with the git 2.39.5 of the runner image (`merge-tree --write-tree`).
  - Forced `.env` (ignored by `.gitignore`): without `include`, `cat .env` fails on both. With `include: [".env"]` it works, the mode is `-rw-------` on both, and the file is not in the result of `sync_back`. The home worktree keeps the file at mode 0644 and git ignores it.
  - Terminals: `POST /api/v1/sessions/{id}/terminals {cols, rows, executor}` for both. Input `uname -s; pwd; ls` gave `Linux` / `/data/checkouts/<ws>/<session>` and `Darwin` / `.../perry-executor-test/checkouts/<ws>/<session>`, with the checkout files. The `Terminal` has `executor_id` and `executor_name`.
  - Revoke: `DELETE /api/v1/executors/{id}` of `mac`: the list shows `mac offline revoked`, the executor log shows `the connection closed` and then `1008 authentication failed` at every retry. I removed `key` and `config.toml`, made a new token and enrolled again (new id `<executor id>`). The revoked record stays in the list (the UI should hide it or mark it).
  - Windows: `rustup target list --installed` has no `x86_64-pc-windows-msvc` (I did not install it). The `cfg(windows)` code is still not compiled.
- State left: the stack runs with the new server and runner images (the workspace runner was recreated). The Linux executor runs as the container `perry-executor-linux-1` (volume `executor-linux-data`). The macOS executor runs with `nohup`: PID in `~/Library/Application Support/perry-executor-test/pid` (PID 16669 at the end), log `<scratch dir>`, root `~/Library/Application Support/perry-executor-test`. The test session is `<executor id>` ("WI-092 executors live check").
- Not done: Windows (target missing, user installs by hand). No launchd plist test (the doc has an untested plist). The `executor.sh token` path with a real admin cookie was only tried with a bad cookie (403); I made the live tokens in the Chrome page. The local server restart because of `PERRY_EXECUTOR_BIND_ADDR`: a later `compose up` without this variable publishes the listener on loopback only (the Linux executor is not affected, it uses the stack network).
- Checks: `main` merged (already up to date). `scripts/check-all.sh` passed after the review fixes.

### Orchestrator check (2026-11-30)

- The macOS executor process stopped when the child thread ended. I started it again from `target/release/perry-executor run` with `PERRY_EXECUTOR_HOME` set to the test root. It connected as `mac` with the same id.
- Chrome, desktop 1280 px:
  - Settings > Instance > Runners shows `linux` and `mac` online, and the revoked `mac` with a red dot and "revoked". The Add runner form and the Edit form (name, labels, workspaces, Revoke) show correctly.
  - In the session "WI-092 executors live check", the `run_on` rows show the runner icon, the name, the command, the exit code and the time. An expanded row shows the arguments and the result text.
  - The panel "+" menu has "Terminal on linux" and "Terminal on mac". `uname -sm; pwd` gave `Darwin arm64` and `Linux aarch64` in the runner checkouts.
  - WI-086: a search for "588ec8" (a settled session) shows "No session matches" while "Show settled" is off. It shows the session when the toggle is on.
- Chrome, phone 390 px with touch: the Runners page, the Add runner form and the `run_on` rows show correctly. The Edit buttons go below the runner details.
- Windows (the user installed it by hand, 2026-11-30): Windows 11 build 26200, x86_64, shell `cmd`, Git for Windows 2.54. The first enroll failed because the machine did not trust the private CA (see WI-093). With `--ca-cert` it enrolled and connected. Parallel `run_on` on `windows` and `linux` passed: `ver`, `cd`, `type hello.c`, and `sync_back` brought `built-windows.txt` back. "Terminal on windows" opened, but no output came back (see WI-094).
- Found: Escape in the Add runner form closes the whole Settings page, not only the form.

## Follow-ups

- Add `PERRY_EXECUTOR_BIND_ADDR` to `deploy/lan.sh` (so that LAN mode publishes the private listener on the LAN address).
- A launchd plist and a Windows scheduled task as files in `deploy/`, and a live test of them.
- Compile and test on Windows (`cargo check --target x86_64-pc-windows-msvc`, then a live install).
- The UI could hide revoked executors, or show them in a separate list.
- A `sync_back` option to skip new files (or an ignore list for binaries) if agents bring back too many build outputs.
- Escape in the Add runner and Edit runner forms should close the form, not the Settings page.
