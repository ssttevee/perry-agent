# Executors (other machines)

An *executor* is a machine that runs commands for Perry sessions. The program on it is `perry-executor`. Use it when a command needs another operating system (for example `xcodebuild` on a Mac) or when you want to move heavy work off the Perry host. [concepts.md](concepts.md) has all the names.

The agent (pi) always stays in the workspace container. An executor only runs commands. It needs the `perry-executor` program and git 2.30 or newer. It needs no Node, no pi and no model key. It needs outbound HTTPS to the server, and the server CA file if the CA is private.

## Quick install

Open Settings > Instance > Executors and click "Add executor". Give a name. Copy the command for the OS of the machine and run it there. The token works once and expires after 1 hour.

- **Linux and macOS:** the command downloads `install-executor.sh` of the release that matches the server.
- **Windows (PowerShell):** the command downloads `install-executor.ps1` of the same release.
- **Docker:** the command runs the image `ghcr.io/ssttevee/perry-executor:<version>` with a volume for the key and the checkouts.

An install script does these steps:

1. It finds the OS and the CPU, and downloads `perry-executor-<version>-<target>.tar.gz` (`.zip` on Windows) and `SHA256SUMS` from the GitHub release.
2. It checks the SHA-256 of the archive. A wrong checksum stops the script.
3. It copies the program to `~/.local/bin` (`%LOCALAPPDATA%\Perry\bin` on Windows).
4. It runs `perry-executor install --url <server> --token <token>`. This command enrolls the machine and installs a service that starts at login or boot, restarts after a failure, and writes a log file.

The service kinds are:

| OS | Service | Log file |
|---|---|---|
| macOS | A launchd user agent `gg.perry.executor` (`~/Library/LaunchAgents`). It starts at login. | `~/Library/Logs/gg.perry.executor.log` |
| Linux, as root | A systemd system unit `gg.perry.executor.service`. | `/var/log/gg.perry.executor.log` |
| Linux, not root | A systemd user unit, with `loginctl enable-linger` so that it starts at boot. | `<config directory>/executor.log` |
| Windows | A Scheduled Task at logon of the user. | `<config directory>\executor.log` |

The options of `perry-executor install` are:

- `--url <server>` and `--token <token>`. The token is needed for the first install and to enroll again.
- `--name <name>`, `--root <dir>`, `--shell <command>` (Windows). They have the same meaning as for `enroll`.
- `--ca-url <url>` downloads the CA file of a private CA to `~/.perry-executor/<server host>/ca.crt` and trusts it. `--ca-cert <file>` uses a file that you have.
- `--service-name <name>`, `--service-kind <kind>` and `--no-service` for special cases.
- `--no-capture-path` keeps the fixed `PATH` of the service. See "The environment of the service" below.

A repeat of the command is safe. It replaces the service and keeps the key. With a new `--token`, it enrolls the machine again, and the old entry in the Executors list stays until you revoke it.

### The environment of the service

A service gets a small environment from its manager. A tool that only your shell profile adds to the `PATH` (for example Zig in `~/.zshrc`) is then missing for the commands of the executor. Two things fix this.

**1. `install` writes the `PATH` of your shell into the service** (launchd and systemd).

- It takes the `PATH` of the shell that runs `install`. It puts the usual places after it: `/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin`. Each directory stays once.
- Run `install` again after you change the `PATH`. The repeat of the command writes the new `PATH`.
- `--no-capture-path` keeps the old fixed list. On Linux it writes no `PATH` line.
- A Scheduled Task on Windows already gets the user environment, including the user `PATH`. Install writes nothing there.
- `perry-executor doctor` shows the `PATH` that the service file sets. This is the value in the file. It is not the `PATH` of the running process.

**2. The `[env]` table of `config.toml`** gives extra variables to each command and each terminal. Use a TOML literal string (single quotes), so that Windows backslashes stay as they are:

```toml
[env]
ZIG = 'C:\Tools\Zig\zig.exe'
# Windows:
PATH = 'C:\Tools\Zig;%PATH%'
# macOS and Linux: PATH = "/opt/zig:$PATH"
```

- A value can use `$PATH` (macOS and Linux) or `%PATH%` (Windows, any case) to add to the old `PATH` of the executor process. Other text stays as it is. No other variable is expanded.
- The table wins over the environment of the service and over the environment settings of the server (see below). The executor sets `PERRY_CACHE_DIR`, `TERM` and `COLORTERM` after the table, so the table cannot change them.
- On Unix, a login shell runs the commands. A profile can still change a variable after the table sets it.
- The table is optional. A config without it works as before. `install` with a new `--token` keeps the table.
- The values can be secrets. `doctor` shows the keys only. Do not put the values in a log or a chat.
- The executor reads the table when it starts. Restart the service after a change.

Other commands:

- `perry-executor upgrade` replaces the program with a new one. See "Upgrade an executor" below.
- `perry-executor doctor` checks git, the shell, the directories, the key, the CA file, TLS and the connection to the server. It also shows the size of the caches. `perry-executor doctor --dev` also checks rustup, the pinned toolchains, Zig and Node (from the `PATH` or from mise), (Linux) the C libraries of the UI build and (Windows) Git Bash. See "Executors for Perry development". Each line starts with `OK`, `FIX` or `NOTE`, and has a one-line fix. The exit code is 1 when one check fails.
- `perry-executor uninstall` removes the service. `perry-executor uninstall --purge` also deletes the key, the config, the log, the checkouts and the caches. It keeps other files in the config directory. Revoke the executor in the Executors page too.

To test the install without a release, set `PERRY_EXECUTOR_ARCHIVE=<archive>` and `PERRY_EXECUTOR_SHA256SUMS=<file>`, and run `scripts/install-executor.sh` (or `.ps1`). Build the archive with `scripts/release/executor.sh <target>`. The manual steps follow.

## Upgrade an executor

`perry-executor upgrade` replaces the program of an installed executor. The service keeps its settings.

```
perry-executor upgrade --release 0.0.2          # download from the GitHub release
perry-executor upgrade --binary ./perry-executor  # use a file that you built
```

- `--release <version>` downloads `perry-executor-<version>-<target>.tar.gz` (`.zip` on Windows) and `SHA256SUMS` from the release `v<version>` of the project. It checks the digest of the archive before it unpacks anything. It needs `tar` (Windows 10 and later has it).
- `--binary <path>` uses a file that you built, for example with `cargo build -p perry-executor --release`.
- The command copies the new program next to the installed one, and runs `<new program> --version`. When that fails, the command prints the reason and changes nothing. The old program stays.
- When an executor runs, `upgrade` returns at once and leaves a request. The executor refuses new commands (with the error `executor_upgrading`), waits for the commands that run, and then swaps. So an agent can run `upgrade` inside a `run_on` command. The command ends first, and then the swap happens.
- Open terminals end at the swap, like at any restart. The executor connects again with the new program.
- When no executor runs, `upgrade` swaps the files at once.
- `--target <path>` names the installed program. The default is the program of the running executor, so a copy of the program in a build directory can run `upgrade` too.

How the swap works:

- Linux and macOS: the executor saves the old file as `.old`, the new file replaces it with a rename, and the process runs `exec` on it (if that fails, the old file comes back) with the same arguments. The process id stays the same, so systemd and launchd keep working.
- Windows: the running `perry-executor.exe` is renamed to `perry-executor.exe.old`, the new file moves in, the new program starts, and the old process exits. The next start deletes the `.old` file. If a step fails, the old program comes back.
- A change of the protocol (the numbers `EXECUTOR_PROTOCOL_MIN` and `EXECUTOR_PROTOCOL_VERSION`) always uses two releases. So it does not matter if you upgrade the executors or the server first. See `perry-protocol`.
- The executor in the Docker stack is updated with its image, not with `upgrade`.

For a development build, build the program on the executor with `run_on` and then run `upgrade --binary` in a second step.

## The order of the environment

A command and a terminal get their environment in this order. A later step wins.

1. The environment of the executor process (the service environment and, for a login shell, the profile).
2. The environment settings of the server (design v9 section 11). The server sends the effective settings of the workspace (instance and workspace values, `{WORKSPACE}` already replaced) with each command and each terminal. The executor expands `${NAME}` with its own environment and with `PERRY_CACHE_DIR`. An unknown name becomes empty, and `$${` gives a literal `${`. A setting does not see another setting. On Windows the executor writes `${PERRY_CACHE_DIR}` with forward slashes. The executor ignores the names that Perry owns (`PERRY_*`, `PI_*`, `PATH`, `HOME`, `USER`, `SHELL`, `PWD`).
3. The `[env]` table of `config.toml`. A machine can correct a value of the server here.
4. `PERRY_CACHE_DIR`, `TERM` and `COLORTERM`.

An old executor ignores the settings. A new executor with an old server gets none.

## Caches

Each command and each terminal gets the environment variable `PERRY_CACHE_DIR=<root>/cache/<workspace id>`. All sessions of one workspace share the directory. Build tools can keep their output there (for example `CARGO_TARGET_DIR=$PERRY_CACHE_DIR/target`). `perry-executor prune` does not touch it. `perry-executor doctor` shows its size, and `uninstall --purge` deletes it.

## Executors for Perry development

An agent that changes Perry itself can run `scripts/check-all.sh` on Linux, macOS and Windows. For this, one executor for each OS needs the Rust toolchains, Zig and Git Bash. The workspace container is the Linux part. Add an executor on a Mac and on a Windows PC, with the labels `os=macos` and `os=windows` (the executor sets them).

The file `mise.toml` in the repository root lists the tools with exact versions: Zig, Node, shellcheck and actionlint. [mise](https://mise.jdx.dev) installs them for one user, on Linux, macOS and Windows. Use the same steps on each machine:

1. Install mise (see https://mise.jdx.dev/getting-started.html) and rustup (https://rustup.rs).
2. In a checkout of Perry, run `mise trust` and `mise install`. mise puts the tools in its data directory (`MISE_DATA_DIR`). It does not change the system.
3. On Linux, install the C libraries with the OS package manager (below). mise does not install C libraries.
4. Run `perry-executor doctor --dev`.

`scripts/check-all.sh` does step 2 itself when `mise` is on the `PATH`. It runs the steps with the tools of mise, and it prints the path and the source of each tool at the start. Set `PERRY_NO_MISE=1` to ignore mise. A `ZIG` that you set wins over mise. Without mise, the script works as before: put the tools on the `PATH` yourself. To keep the tools in a separate directory (for a test, for example), set `MISE_DATA_DIR`, `MISE_CACHE_DIR` and `MISE_CONFIG_DIR`.

Run `perry-executor doctor --dev` on each machine. It does the normal checks, and then checks these tools. It runs them in the shell of the executor (`$SHELL -lc`, or the `shell` of `config.toml`), so it sees the same `PATH` as `run_on`. Each line starts with `OK`, `FIX` or `NOTE`, and has a one-line fix. A `NOTE` does not fail the check: `doctor` could not decide. The exit code is 1 when one check has `FIX`.

| Tool | Needed for | Check |
|---|---|---|
| rustup | both Rust toolchains | `rustup --version` runs |
| Toolchains `stable` and `1.100.0` | the root workspace (`rust-toolchain.toml`) and `ui/` (`ui/rust-toolchain.toml`) | listed by `rustup toolchain list` |
| Zig 0.17 | `ui/terminal` builds libghostty-vt | `zig version` (or `$ZIG`) starts with `0.17.`. A Zig of mise counts, see below. |
| Node 20 or later | not needed by `scripts/check-all.sh`. The scripts in `ui/web/scripts` and a local pi need it (Node 22 for the mobile check). | `node --version`. A Node of mise counts. |
| C libraries and clang (Linux only) | the `ui` build scripts (for example `yeslogic-fontconfig-sys`) | `pkg-config --exists` for fontconfig, wayland-client, xkbcommon, xkbcommon-x11, x11-xcb, xcb, alsa and vulkan, and `clang` on the `PATH`. The fix line has the apt command. |
| Git Bash (Windows only) | `scripts/check-all.sh` is a bash script | the `shell` in `config.toml` is `bash.exe` |

How `doctor --dev` finds Zig and Node:

- When `mise` runs in the shell of the executor and the current directory has a `mise.toml`, `doctor` asks `mise exec -- zig version` and `mise exec -- node --version`. The line says `(from mise)`. When mise cannot run the tool, the fix is `mise trust` and `mise install`.
- When `mise` runs, but the current directory has no `mise.toml`, and the tool is not on the `PATH`, `doctor` cannot know. It prints a `NOTE`. Run `mise which zig` in a checkout to check, or run `doctor --dev` in the checkout.
- When a tool is on the `PATH`, `doctor` checks that version, as before. A `ZIG` variable wins over mise.

### The service PATH

A service gets a small environment from its manager. A tool that only your shell profile adds to the `PATH` is then missing. mise tools are in this group: `mise activate` in `~/.zshrc` does not run for a command of the executor. Use one of these ways:

- Run `scripts/check-all.sh`. It puts the tools of mise on the `PATH` itself, as long as the `mise` program is on the `PATH` of the command. The directory of the `mise` program is the only entry that you need in the `PATH` of the profile (`~/.zprofile` or `~/.profile`) or in the `[env]` table of `config.toml`. The default directory on Linux and macOS is `~/.local/bin`.
- Or add the shims directory of mise (`~/.local/share/mise/shims`) to the `PATH` in the same place. Then `zig` and `node` work in each command, also outside a checkout.

If you use a service, run `install` again after a change, so that the service gets your `PATH`.

### macOS

1. Install the Xcode command line tools: `xcode-select --install`.
2. Install rustup from https://rustup.rs. Then run `rustup toolchain install stable 1.100.0 --profile minimal`. The `rust-toolchain.toml` files add `rustfmt`, `clippy` and the wasm target on the first cargo call.
3. Install mise (for example `brew install mise`). Make sure that the `mise` program is on the `PATH` of a non-interactive login shell, because commands run with `$SHELL -lc`. Put the line in `~/.zprofile`, not only in `~/.zshrc`. In the checkout, run `mise trust` and `mise install`.
4. Without mise: install Zig 0.17 (for example from https://ziglang.org/download/) and put it on the `PATH` in `~/.zprofile`. A different way is to set `ZIG` there, or to put `ZIG` or `PATH` in the `[env]` table of `config.toml`. Install Node 20 or later too. When you use nvm, load it in `~/.zprofile`.
5. Run `perry-executor doctor --dev`.

### Linux

1. Install the build tools and the libraries of the UI (Debian and Ubuntu names). The script `scripts/dev/linux-deps.sh` has the one list of packages. CI and the dev workspace image use it too:
   ```sh
   sudo apt install git curl
   scripts/dev/linux-deps.sh            # prints the apt-get command
   scripts/dev/linux-deps.sh --install  # runs it, with sudo
   ```
   `doctor --dev` checks these libraries (see the table). Without them, the `ui` steps of `scripts/check-all.sh` fail (for example in the build script of `yeslogic-fontconfig-sys`).
2. Install rustup and the toolchains as on macOS.
3. Install mise, and put the `mise` program on the `PATH` in `~/.profile`, because commands run in a login shell. In the checkout, run `mise trust` and `mise install`. Without mise, install Zig 0.17 and Node and put them on the `PATH` in `~/.profile`. mise installs shellcheck and actionlint too.
4. For a service of a user that is not root, run `loginctl enable-linger <user>` as root, so that the service starts at boot. `install` tries this too.
5. Run `perry-executor doctor --dev`.

### Windows

1. Install [Git for Windows](https://gitforwindows.org/). It gives `bash.exe`.
2. Install rustup (`rustup-init.exe`, MSVC toolchain) and the Visual Studio Build Tools with the Windows SDK. Then run `rustup toolchain install stable 1.100.0 --profile minimal`.
3. Install mise (for example `winget install jdx.mise`). Add the directory of `mise.exe` to the user `PATH`. In a checkout, run `mise trust` and `mise install` in Git Bash. `scripts/check-all.sh` uses the tools of mise from there. Without mise: install Zig 0.17 (the zip for `x86_64-windows`), add its directory to the user `PATH`, or set `ZIG`. You can also set it in the `[env]` table of `config.toml`, for example `ZIG = 'C:\Tools\Zig\zig.exe'` (single quotes keep the backslashes). Restart the executor after a change.
4. Without mise: install Node 20 or later.
5. Make the executor run commands in Git Bash. Enroll with `--shell` (PowerShell syntax):
   ```powershell
   perry-executor.exe install --url <server> --token <token> --shell '"C:\Program Files\Git\bin\bash.exe" -lc'
   ```
   Or set `shell` in `config.toml` to the same value. Use a TOML literal string (single quotes), so that the backslashes stay as they are: `shell = '"C:\Program Files\Git\bin\bash.exe" -lc'`. The program can be in double quotes, because the path has spaces. A command in `run_on` is then a bash command line, and the same `scripts/check-all.sh` line works on all OSes. `perry-executor doctor --dev` checks the tools through this shell.
6. The environment settings of the server can give build variables that are for the workspace container, for example `RUSTC_WRAPPER=sccache`. A machine without that tool then fails each cargo call with `could not execute process sccache ... program not found`. Install the tool, or set an empty value in the `[env]` table of `config.toml` (an empty `RUSTC_WRAPPER` turns the wrapper off):
   ```toml
   [env]
   RUSTC_WRAPPER = ''
   ```
   This applies to macOS and Linux executors too.
7. Restart the executor after a change of `config.toml` (log off and on, or end and run the Scheduled Task `gg.perry.executor`). Do not stop the task from a `run_on` command: the command runs in the executor, and the stop ends it too.
8. Run `perry-executor doctor --dev` from PowerShell. It shows `shell: ...bash.exe` and the `[env]` keys.

Notes for Windows:

- Git must keep LF line endings in shell scripts. The file `.gitattributes` of Perry sets `*.sh text eol=lf`.
- `scripts/check-all.sh` changes `PERRY_CACHE_DIR` to a path with forward slashes (`cygpath -m`). Keep the cache path short: some build tools fail with paths of more than 260 characters.
- Enable long paths (`git config --system core.longpaths true`) when a build fails with "path too long".
- Antivirus programs slow down cargo. Exclude the cache directory when a build is very slow.

### Run the checks

`scripts/check-all.sh` runs all steps, also after a failure. It prints a summary of 40 lines or less at the end. See "Checks on three OSes" in `AGENTS.md`.

## 1. How it works

- The executor connects out to the Perry server with a WebSocket. The server needs no SSH key and no route into the machine.
- Before a remote command, the workspace container makes a snapshot commit of the worktree (with uncommitted and new files) and sends it as a git bundle. The executor keeps one checkout for each session. Build output (`target/`, `node_modules/`) stays there between commands.
- Files that git ignores (`.env`) stay home. A call to `run_on` can force them with `include`. They go on a side channel and the executor writes them with mode `0600`.
- With `sync_back`, changed, deleted and new files (not ignored by git) come back and merge into the worktree. A file that changed on both sides is a conflict. It stays as it is, and the result lists it.
- The agent has two tools: `list_runners` and `run_on`. The design is in [design-v6.md](design-v6.md).

## 2. Enroll an executor

1. In Perry, open Settings > Instance > Executors (you must be an instance admin) and click "Add executor". Give a name. The dialog shows a one-time token (valid for 1 hour) and the commands.
2. On the machine, run `perry-executor enroll <server url> --token <token> --name <name>`. The executor makes an ed25519 key pair, keeps the private key in its config directory (mode `0600`) and sends the public key with the token.
3. Run `perry-executor run`. It connects and stays connected. It connects again after a loss, with a back-off.

The config directory is `$PERRY_EXECUTOR_HOME`, else `~/.config/perry-executor` (Linux, macOS) or `%APPDATA%\perry-executor` (Windows). It holds `config.toml` and `key`. The checkouts are in `<root>/checkouts`. The root is the config directory unless you give `--root`.

### Private CA

A server with a private CA (for example the local stack) has a certificate that the machine does not trust. Then `enroll` fails with `invalid peer certificate: UnknownIssuer` and the hint `pass --ca-cert <file>`. Give the executor the CA file with `--ca-cert <ca.crt>` at `enroll`. The executor saves the absolute path in `config.toml` and uses it in later runs. Keep the file at that path. Use one path for each server.

The Executors page makes this step for you when the server knows how to get the CA:

- `PERRY_EXECUTOR_CA_URL` (the `[api] executor_ca_url` setting) is a URL for the CA file. Each command first downloads the file to `~/.perry-executor/<server host>/ca.crt` (`%USERPROFILE%\.perry-executor\<server host>\ca.crt` on Windows). `<server host>` is the host and the port of the server URL, with `_` in place of each other character, for example `perry.example.com_9443`. Each server has its own directory, so two servers do not replace the CA file of each other. Then it runs `enroll --ca-cert` with this file. A failed download stops the command. `deploy/lan.sh on` sets the variable to `http://<ip>:<ca port>/perry-ca.crt`. `deploy/lan.sh off` clears it.
- `PERRY_EXECUTOR_CA_FILE` (`executor_ca_file`) is the path of the CA file on the server host. Use it when there is no download URL. The commands then expect the file at the same path as above, without a download. The page shows a note that tells the administrator to copy the file to the machine first.
- When both are set, the URL wins. An empty variable is ignored. Without them, the commands have no CA step.

The manual steps are:

```sh
# macOS and Linux
mkdir -p ~/.perry-executor/<server host>
curl -fsSLo ~/.perry-executor/<server host>/ca.crt http://<ip>:9080/perry-ca.crt
perry-executor enroll https://<server> --token <token> --ca-cert ~/.perry-executor/<server host>/ca.crt
```

```powershell
# Windows
New-Item -ItemType Directory -Force "$env:USERPROFILE\.perry-executor\<server host>" | Out-Null
Invoke-WebRequest -Uri http://<ip>:9080/perry-ca.crt -OutFile "$env:USERPROFILE\.perry-executor\<server host>\ca.crt"
perry-executor.exe enroll https://<server> --token <token> --ca-cert "$env:USERPROFILE\.perry-executor\<server host>\ca.crt"
```

The CA download uses plain HTTP. An attacker on the network can replace the file. Compare the SHA-256 fingerprint with the value that `deploy/lan.sh on` prints, through a channel that you trust: `openssl x509 -in ca.crt -noout -fingerprint -sha256`. When the CA changes, download the file again to the same path and restart the executor.

You can also make a token on the command line: `PERRY_SESSION=<perry_session cookie of an admin> deploy/executor.sh token <name>`.

## 3. macOS

Install Rust and git (Xcode command line tools). From the repository root:

```sh
cargo build -p perry-executor --release
target/release/perry-executor enroll https://perry.example --token <token> --name mac
target/release/perry-executor run
```

To run it at login, copy the binary to a fixed place (for example `~/.local/bin/perry-executor`) and make `~/Library/LaunchAgents/gg.perry.executor.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>gg.perry.executor</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Users/YOU/.local/bin/perry-executor</string>
    <string>run</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardErrorPath</key><string>/Users/YOU/Library/Logs/perry-executor.log</string>
  <key>StandardOutPath</key><string>/Users/YOU/Library/Logs/perry-executor.log</string>
</dict>
</plist>
```

Then run `launchctl load ~/Library/LaunchAgents/gg.perry.executor.plist`. Commands run with your login shell (`$SHELL -lc`). The `PATH` of the login shell is still a start from the `PATH` of the plist. `perry-executor install` writes the `PATH` of your shell into the plist for you. To add tools by hand, add them to the `PATH` of the plist, or use the `[env]` table.

## 4. Linux

### Docker

The image is `docker/executor/Dockerfile` (see `docker/executor/README.md`). The stack has a compose profile `executors` with the service `executor-linux`:

```sh
deploy/executor.sh linux            # uses PERRY_EXECUTOR_TOKEN, or PERRY_SESSION to make a token
```

The service enrolls on its first start through the public URL, then connects through the private listener (`http://perry-server:7443`) on the stack network. The key and the checkouts are in the volume `executor-linux-data`. Keep the volume, or the executor enrolls again as a second executor.

On another host, run the image with `docker run -v executor-data:/data -e PERRY_EXECUTOR_URL=... -e PERRY_EXECUTOR_TOKEN=... perry-executor:dev`.

### Native

Install Rust, git and a C toolchain. Then build and run as on macOS. For a service, use a systemd unit:

```ini
[Unit]
Description=Perry executor
After=network-online.target

[Service]
User=perry
ExecStart=/usr/local/bin/perry-executor run
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
```

Run `perry-executor enroll` as the same user first. With `perry-executor install` the unit gets an `Environment="PATH=..."` line with the `PATH` of your shell. To add tools by hand, add such a line, or use the `[env]` table.

## 5. Windows

Install [Git for Windows](https://gitforwindows.org/) and Rust (MSVC toolchain). In PowerShell:

```powershell
cargo build -p perry-executor --release
.\target\release\perry-executor.exe enroll https://perry.example --token <token> --name win --shell "pwsh -NoProfile -Command"
.\target\release\perry-executor.exe run
```

Commands run with `cmd /C` unless you give `--shell` at `enroll` (the value goes to `config.toml`). `git` must be on the `PATH` of the user that runs the executor. To run it at logon, make a scheduled task:

```powershell
$a = New-ScheduledTaskAction -Execute "C:\perry\perry-executor.exe" -Argument "run"
$t = New-ScheduledTaskTrigger -AtLogOn
$s = New-ScheduledTaskSettingsSet -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit ([TimeSpan]::Zero)
Register-ScheduledTask -TaskName "Perry executor" -Action $a -Trigger $t -Settings $s
```

The Scheduled Task from `perry-executor install` gets the user environment at logon. Set tool paths in the user `PATH` or in the `[env]` table, and restart the task after a change. A Windows service (for example with NSSM) also works. The service user needs the same `PATH` and the same config directory. The Windows code has no live test yet: the first install is a test. Report problems as work items.

## 6. The private listener

With an existing reverse proxy (`deploy/setup.sh --external-proxy`), the executor container enrolls through the public URL with the system CA store: the stack has no CA file for it. `deploy/executor.sh` prints the commands without `--ca-cert` in this mode. The proxy must not have a forward-auth gate for `/executor/connect` and `POST /api/v1/executors/enroll`. See `deploy/README.md`, section 1d.

The public URL works for an executor, because Caddy sends `/executor/connect` and `POST /api/v1/executors/enroll` to the server and the stack has no forward-auth gate. The executor proves its identity with its key. The server checks the signature itself.

For a LAN or a Tailscale network you can use a second, plain listener. It serves only `/executor/connect`.

- Set `PERRY_EXECUTOR_LISTEN` (or `[executor] listen` in `perry-server.toml`), for example `0.0.0.0:7443`. The compose file sets it (keep the port 7443 there) in the server container and publishes the port on `${PERRY_EXECUTOR_BIND_ADDR:-127.0.0.1}:${PERRY_EXECUTOR_PORT:-7443}`.
- Set `PERRY_EXECUTOR_BIND_ADDR` to a LAN or Tailscale address of the host to let other machines connect. Never publish it on an untrusted network.
- On the executor, enroll through the public URL, then set `server_url = "http://<host address>:7443"` in `config.toml`. TLS on this listener is optional. Tailscale encrypts the traffic already. On a LAN, the traffic is not encrypted, but the key signature still proves who connects.
- The workspace containers can reach the listener too (`http://perry-server:7443`).

## 7. Trust and security

- An executor runs the commands of agents with the rights of its user. Use a user account with only the files that a build needs. Do not give an executor your main account on a machine with secrets that agents must not read.
- Only an instance admin makes enrollment tokens. A token works once and expires after 1 hour.
- The private key is in the config directory with mode `0600`. Anyone with the key can connect as the executor. Revoke the executor in Settings > Instance > Executors if the key leaks or the machine goes away. The server then closes the connection.
- A workspace can use all executors, or only those that an admin allows (the "Workspaces" setting of the executor).
- The listener has no TLS. Keep it on a trusted network. An agent in a workspace container can reach it, but it needs a valid key to connect.
- Forced files (`include`) leave the workspace container. Use them only for files that the command needs.
- `perry-executor prune` removes old checkouts. Stop `run` first.

## 8. Troubleshooting

### A terminal shows no output

Run the hidden command `pty-check` on the executor machine. It starts the terminal shell in the current directory without a server. It shows each output chunk as escaped text for 5 seconds. After 1 second it writes `echo perry-pty-ok` and Enter. At the end it prints the number of bytes read, whether `perry-pty-ok` came back, and the state of the shell.

```
perry-executor pty-check --seconds 8
```

- `0 byte(s) read`: the shell wrote nothing. The fault is in the pseudo-terminal. On Windows, ConPTY asks for the cursor position (`\x1b[6n`) at start and waits for the answer. The executor answers it. If the check shows `\x1b[6n` but no more output, report it with the full output.
- Bytes come back but `perry-pty-ok` does not: the shell starts, but it does not read the input.
- Both work in `pty-check` but the terminal in the browser is empty: the fault is between the executor and the server. Use the debug logs.

### Debug logs

Set `RUST_LOG=perry_executor=debug` before `perry-executor run`. The executor then logs the start of each terminal (program, arguments, directory, size), the first output of the shell, each input write, the end of the output, and the exit of the shell.

The executor writes its logs to stderr. In Windows PowerShell 5, `2>&1` shows each log line as a `NativeCommandError`. The lines are correct, but to keep the output clean, let `cmd` do the redirect:

```powershell
$env:RUST_LOG = "perry_executor=debug"
cmd /c ".\target\release\perry-executor.exe run 2>&1" | Tee-Object -FilePath perry-executor.log
```
