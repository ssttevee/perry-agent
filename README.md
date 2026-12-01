# Perry

Perry is a self-hosted, multi-user manager for the [pi](https://github.com/badlogic/pi-mono) coding agent. It is for home labs and small teams.

You run the Perry server on one host with Docker. Each workspace gets its own container, the workspace container. The agent (pi) runs in that container. You open your sessions from the desktop app, from a browser, from a phone (PWA) or from the hosted client. You can add other machines as executors, so that the agent can run commands on a Mac or on Windows.

<!-- Screenshot placeholder: add docs/images/perry-desktop.png and show it here. -->

Perry version 0.0.1 is the first public release. It is an early release. The apps are not signed (see [Open an app that is not signed](#open-an-app-that-is-not-signed)).

## The parts

The names below are the names that the docs and the UI use. [docs/concepts.md](docs/concepts.md) has the full list, a picture and the details.

| Part | What it is | Requirements |
|---|---|---|
| Server | `perry-server`: the API, the web client, the sign-in and the database. | One host with Docker Engine 24 or newer and Compose v2. 2 CPUs, 4 GB RAM, 20 GB disk. Access to the Docker socket. Permission to run privileged containers. An OIDC provider (the stack includes Authelia). |
| Workspace container | One container for each workspace. It runs pi, the git worktrees and the terminals. The server makes it. | Nothing more. The server pulls the image. |
| Executor | `perry-executor` on another machine. It runs commands and terminals for the agent. | Linux, macOS or Windows. git 2.30 or newer, a shell, outbound HTTPS to the server. No Node, no pi, no model key. |
| Client | The desktop app, the web client (also a PWA) or the hosted client. | A browser with WebAssembly, or the desktop app. |

## Quick start

You need the server first. Then you pick one client. An executor is optional.

### 1. Start the server stack

You need a host with Docker Engine 24 or newer, Compose v2, `openssl` and `curl`.

```sh
curl -fLO https://github.com/ssttevee/perry-agent/releases/download/v0.0.1/perry-deploy-0.0.1.tar.gz
tar xzf perry-deploy-0.0.1.tar.gz
cd perry-deploy-0.0.1
./setup.sh
docker compose --env-file .generated/compose.env up -d
```

`./setup.sh` checks the host, pulls the images from `ghcr.io/ssttevee`, and makes the keys and the config. It prints one fix for each failed check.

Open `https://perry.localhost:8443`. The browser warns about the certificate, because a local CA signed it. Sign in as `alice`. The password is in `.generated/passwords.txt`. Then make a workspace. The server starts its workspace container.

To reach the stack from a phone, or to use a real domain, read [deploy/README.md](deploy/README.md).

### 2. Pick a client

Pick one of these. You can use more than one, and each can have more than one server.

**The desktop app.** Download the file for your system from the [releases page](https://github.com/ssttevee/perry-agent/releases/latest) (see [Downloads](#downloads)). Open it (see [Open an app that is not signed](#open-an-app-that-is-not-signed)). Click "Add server", enter the URL of your server and sign in.

**The web client of your server.** Open the URL of the server in a browser. The server serves the client. No install is needed.

**The hosted client.** Open <https://ssttevee.github.io/perry-agent/> in a browser. Click "Add server", enter the URL of your server and sign in. The hosted client is a static page. It talks to your server directly. These rules apply:

- The server URL must use HTTPS. A page that uses HTTPS cannot call an HTTP server.
- The device must trust the certificate of the server. For a private CA, install the CA on the device.
- The server must allow the origin `https://ssttevee.github.io`. This is the default of `[web] trusted_client_origins`.

**The PWA (phone, tablet or desktop).** Open the web client or the hosted client in Chrome. Use "Install app" (or "Add to Home screen" on Android). The installed app opens without the browser bar, and it starts without a network. It shows "not connected" until the server is reachable.

### 3. Add an executor (optional)

An executor lets the agent run commands on another machine. In the client, open Settings > Instance > Executors and click "Add executor". Copy the command for the system of the machine and run it there. [docs/executors.md](docs/executors.md) explains the steps, the service and the private CA.

For a Linux or macOS machine, the command looks like this:

```sh
curl -fsSL https://github.com/ssttevee/perry-agent/releases/download/v0.0.1/install-executor.sh | sh -s -- --url https://perry.example.com --token TOKEN
```

Replace `https://perry.example.com` with the URL of your server and `TOKEN` with the token that the dialog shows. The dialog fills in both values for you.

## Downloads

All files are on the [releases page](https://github.com/ssttevee/perry-agent/releases/latest). `SHA256SUMS` lists the checksum of each file.

| File | For |
|---|---|
| `perry-desktop-0.0.1-macos-arm64.dmg` | macOS 13 or newer, Apple silicon |
| `perry-desktop-0.0.1-macos-x86_64.dmg` | macOS 13 or newer, Intel |
| `perry-desktop-0.0.1-windows-x86_64.zip` | Windows 10 or newer |
| `perry-desktop-0.0.1-linux-x86_64.tar.gz`, `perry-desktop-0.0.1-linux-aarch64.tar.gz` | Linux with glibc (Ubuntu 24.04 or newer), X11 or Wayland |
| `perry-executor-0.0.1-<target>.tar.gz` (`.zip` on Windows) | The executor program. Targets: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` |
| `install-executor.sh`, `install-executor.ps1` | One-command install of an executor (Linux and macOS; Windows) |
| `perry-web-0.0.1.tar.gz` | The web client. A server can serve it. A static host can serve it under any path. |
| `perry-deploy-0.0.1.tar.gz` | The compose stack for the server |
| `SHA256SUMS` | The SHA-256 checksum of each file above |

The container images are on GitHub Packages for `linux/amd64` and `linux/arm64`:

- `ghcr.io/ssttevee/perry-server`
- `ghcr.io/ssttevee/perry-workspace`
- `ghcr.io/ssttevee/perry-executor`

Each has the tags `0.0.1`, `0.0` and `latest`.

To check a download, run this command in the folder of the files:

```sh
shasum -a 256 -c SHA256SUMS --ignore-missing   # macOS
sha256sum -c SHA256SUMS --ignore-missing       # Linux
```

On Windows, run `Get-FileHash <file> -Algorithm SHA256` and compare the value with the line in `SHA256SUMS`.

### Linux libraries for the desktop app

The Linux app needs these libraries at run time. On Ubuntu:

```sh
sudo apt install libxkbcommon-x11-0 libwayland-client0 libxcb1 libfontconfig1 \
  libvulkan1 mesa-vulkan-drivers libasound2t64 gnome-keyring
```

The app keeps its sign-in tokens in a Secret Service (GNOME Keyring or KWallet). Without one, the sign-in fails. Start the app with `PERRY_CREDENTIALS=memory` to keep the tokens only until you quit. The tarball has `install.sh`. It installs the app for your user in `~/.local`.

## Open an app that is not signed

The release files are not signed. Apple and Microsoft do not know the publisher, so the system blocks the first start. You can allow the app once.

**macOS.** The app is signed ad hoc, but it is not notarized. Gatekeeper blocks it on first start.

1. Open the `.dmg` and drag `Perry.app` to `Applications`.
2. Open `Perry.app`. The system says that it cannot check the app. Click "Done" (not "Move to Trash").
3. Open System Settings > Privacy & Security. Scroll down to the message about "Perry". Click "Open Anyway" and enter your password.
4. Open `Perry.app` again and click "Open".

You can also remove the quarantine mark in a terminal: `xattr -dr com.apple.quarantine /Applications/Perry.app`.

The first sign-in asks for access to the keychain. Click "Always Allow".

**Windows.** SmartScreen shows "Windows protected your PC".

1. Unzip the file. Right-click `perry-desktop.zip` > Properties and select "Unblock" before you unzip, if you see that box.
2. Double-click `perry-desktop.exe`.
3. In the SmartScreen window click "More info", then "Run anyway".

**Linux.** No system block. Run `chmod +x perry-desktop` if the file is not executable.

The same rules apply to `perry-executor` on macOS and Windows. The install scripts download the file with `curl` or PowerShell, so the system does not add a quarantine mark.

## Build from source

Run all commands from the root of a checkout. Each asset has a script in `scripts/release/`. The GitHub workflows call the same scripts. The output goes to `dist/`.

Tools that you need:

- Rust. Use [rustup](https://rustup.rs). The root workspace uses the stable toolchain. The `ui/` workspace is separate, and `ui/rust-toolchain.toml` pins Rust 1.100.0. Rustup installs it when you build in `ui/`.
- Zig 0.17.0 on `PATH` (or set `ZIG` to the program). Every build of `ui/` needs it. Download it from <https://ziglang.org/download/>.
- git, and network access for the first build.

| Asset | Command | Output | Also needs |
|---|---|---|---|
| macOS desktop app | `scripts/release/desktop-macos.sh [--target aarch64-apple-darwin\|x86_64-apple-darwin]` | `dist/perry-desktop-<version>-macos-<arm64\|x86_64>.dmg` | A Mac with Xcode command line tools. |
| Linux desktop app | `scripts/release/desktop-linux.sh` | `dist/perry-desktop-<version>-linux-<x86_64\|aarch64>.tar.gz` | Linux. The build packages below. |
| Windows desktop app | `pwsh scripts/release/desktop-windows.ps1` | `dist\perry-desktop-<version>-windows-x86_64.zip` | Windows, Visual Studio Build Tools with the Windows SDK. |
| Executor | `scripts/release/executor.sh <target>` | `dist/perry-executor-<version>-<target>.tar.gz` (`.zip` on Windows) and a `.sha256` file | The Rust target. For the `*-linux-musl` targets: `cargo-zigbuild` 0.24 or newer and a Zig package (`pip install ziglang==0.15.1`). |
| Install scripts | `scripts/release/executor.sh --installers` | `dist/install-executor.sh`, `dist/install-executor.ps1` | — |
| Web client | `scripts/release/web.sh` | `dist/perry-web-<version>.tar.gz` | The `wasm32-unknown-unknown` target (rustup installs it). The script installs `wasm-bindgen-cli` and `wasm-opt` in `ui/web/.tools`. |
| Deploy archive | `scripts/release/deploy-archive.sh` | `dist/perry-deploy-<version>.tar.gz` | — |
| Container images | `scripts/release/images.sh [--image server\|workspace\|executor] [--platform linux/arm64]` | Images in the local Docker. Use `--push` to publish them. | Docker with buildx. |

The Linux desktop build needs these Ubuntu packages:

```sh
sudo apt install build-essential clang cmake pkg-config xz-utils libasound2-dev \
  libfontconfig-dev libwayland-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libvulkan-dev
```

To run the server from the source and not from the images, see "Build from a checkout" in [deploy/README.md](deploy/README.md). To run all the checks, run `scripts/check-all.sh`.

For a release, see [docs/release.md](docs/release.md). The changes of each version are in [CHANGELOG.md](CHANGELOG.md).

## More docs

- [docs/concepts.md](docs/concepts.md): the names and the requirements.
- [deploy/README.md](deploy/README.md): deploy the stack.
- [docs/executors.md](docs/executors.md): executors on other machines.
- [docs/design.md](docs/design.md): the design.
- [docs/work/README.md](docs/work/README.md): the work items.

## License

Perry uses the license MIT or Apache-2.0, as you choose. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
