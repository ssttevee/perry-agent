# Perry UI

This directory is a separate Cargo workspace. The root workspace does not list it. The pinned toolchain is Rust 1.100.0 (`rust-toolchain.toml`). The pinned Zed revision is in `Cargo.toml`.

## Crates

- `perry-ui`: views and widgets on GPUI. It has no native-only code. The web build (WI-017) will use it.
  - `model/`: view model logic with unit tests. It does not use GPUI. It includes `panel.rs` (the tab model of the right panel) and `local_settings.rs` (the typed local settings store).
  - `widgets/`: the text input, selectable text and buttons.
  - `views/`: the root view and the bridge to the client store (`store_model`). Each module has a doc comment with its interface:
    - `shell.rs`: `PerryApp` (layout, dialogs, notices) and the calls of the router.
    - `router.rs`: `MainView` (`Session`, `Draft`, `Settings`). Use `open_session`, `open_draft` and `open_settings(target, section)` of `PerryApp`. All three go through the unsaved-text guard.
    - `sidebar/`: one entry point, `sidebar::render`. The tree, the merged lists and the servers list are in their own files.
    - `session/`: the session view. `transcript.rs` has the rows and `prompt_box.rs` has the prompt box.
    - `panel/`: one render entry for each right panel tab kind (`files`, `file`, `delegate`, `terminal`), and `render_tab` to pick one.
    - `settings/`: the settings pane. It has one view for each section: members, projects, schedules, config files and secrets. `model/settings.rs` has the logic without GPUI (rights, request building, the config editor state, error text).
    - `dialogs.rs`, `modal.rs`: the dialogs.
  - Local settings: `views::local_settings(cx)` gives the typed store. A feature defines its own `SettingKey`. The host supplies the storage (`Host::local_settings`): desktop uses a table in the SQLite client cache, web uses `localStorage`. A read that fails gives the default.
- `terminal` (`perry-terminal`): a terminal on libghostty-vt. `TerminalModel` has no transport and no GPUI (feed, resize, keys, paste, scroll, selection, `Frame`). `TerminalView` draws it in GPUI and emits `TerminalEvent` (`Input`, `Resize`, `Title`). See "Terminal" below.
- `desktop`: the native entry point. It owns the tokio runtime, the SQLite cache and the OS keychain.
- `fixture`: a fake Perry server for tests and manual runs.

## Terminal

`perry-terminal` uses `libghostty-vt` from https://github.com/uzaaft/libghostty-rs at the git revision in `terminal/Cargo.toml`. This revision is the first with `wasm32-unknown-unknown` support. The crates.io release 0.2.2 does not have it. The build script of `libghostty-vt-sys` builds a Zig static library, so **every build of `ui/` needs Zig 0.17** (the native build, `cargo test` and the wasm build). It also fetches the pinned Ghostty source with `git`, and Zig fetches the Ghostty packages. A cold build needs the network once.

Zig setting:

- Put `zig` on `PATH`. On the dev machine: `export PATH="<zig dir>:$PATH"`. Or set `ZIG=/path/to/zig`.
- Offline builds: set `GHOSTTY_SOURCE_DIR` to a checkout of Ghostty at the commit that `libghostty-vt-sys/build.rs` pins, and `GHOSTTY_ZIG_SYSTEM_DIR` to a prepared Zig package directory.
- `LIBGHOSTTY_VT_SYS_OPTIMIZE` (`ReleaseSmall`, `ReleaseFast`, ...) and `LIBGHOSTTY_VT_SYS_CPU` set the optimize mode and the CPU model of the Zig build.
- The server image installs Zig 0.17 in the web stage (`docker/server/Dockerfile`, with a SHA-256 check). `scripts/check-all.sh` stops with a clear message when Zig 0.17 is missing.

The web build registers a secure random source with Web Crypto before the first terminal (`perry_terminal::install_random_source`, called by `TerminalModel::new`).

Demos:

- Desktop shell: `cargo run -p perry-terminal --example shell`. It runs `$SHELL` on a PTY. The PTY code is in the example only (the real PTY is in the runner, WI-039). `PERRY_TERMINAL_SMOKE_MS=3000` closes the window after 3 seconds.
- Web: build with `ui/web/build-web.sh`, serve `ui/web/dist`, and open `index.html#terminal-demo` (a recorded stream: colors, wide characters, scrollback and a `vim` session) or `#terminal-demo-bench` (feeds 1 MiB and writes the time to the `data-terminal-bench` attribute of `<html>`).
- The recording is `terminal/demo/capture.bin`. `terminal/demo/record.py` makes it again (it needs `vim`).

## Checks

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests do not need a network other than 127.0.0.1. The first `cargo test` fetches the GPUI test support. Some Git setups rewrite GitHub URLs to SSH. Then run it once with `GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true`.

## Run the app against fixture servers

1. Start two fixture servers: `cargo run -p perry-fixture -- 7701 7702`.
2. Seed a data directory: `PERRY_DATA_DIR=/tmp/perry cargo run -p perry-desktop --example seed_servers -- "A=http://127.0.0.1:7701" "B=http://127.0.0.1:7702"`.
3. Start the app: `PERRY_DATA_DIR=/tmp/perry PERRY_CREDENTIALS=memory cargo run -p perry-desktop`.
4. Open the Servers tab. Press "Sign in" for each server. The fixture signs in at once.

Open the settings with the "Settings" button of a workspace in the Tree tab. The "Global config" button of a server (Servers tab) opens the global config layer. It needs an instance admin.

The fixture knows the roles of the server. In a test, call `FixtureServer::set_role(Some("editor"))` (`owner`, `editor`, `viewer`, or `None` for an admin who is not a member), `set_admin(true)` and `set_sync_pending(true)`. The fixture follows the rules of the real server: 400 messages for a bad `settings.json`, path or secret name, 409 for "Run now" while a run is open, `x-perry-sync` headers, and hidden `perry.*` secrets. It has no call that returns a secret value.

You can also add the servers in the app with "Add server". A prompt with the word `tool` runs a fake tool call. A prompt with the word `ask` sends a confirm request.

`PERRY_CREDENTIALS=memory` keeps tokens in memory, so the OS keychain is not used. Without it, the app stores tokens in the OS keychain. `PERRY_SMOKE_EXIT_MS=3000` closes the app after 3 seconds.

## Run against a real server

The app signs in through OIDC only. It does not send the dev header. Use the stack in `deploy/` (see `deploy/README.md`).

1. Start the stack. The server URL is `https://perry.localhost:<PERRY_HTTPS_PORT>`.
2. Start the app with the local CA: `SSL_CERT_FILE=../deploy/.generated/tls/ca.crt PERRY_DATA_DIR=/tmp/perry-real cargo run -p perry-desktop`.
3. Add the server URL with "Add server", and press "Sign in". The app opens the system browser for the sign-in.

## macOS app bundle for GUI checks

`cargo run` starts a bare binary. Launch Services does not know it, so tools that open or find apps by name (Finder, `open -a`, computer-use agents) cannot use it. Make a bundle:

```
ui/scripts/macos-dev-app.sh            # debug build; add --release for a release build
open -a "Perry Dev"
```

The script builds `perry-desktop`, makes `~/Applications/Perry Dev.app` (bundle id `dev.perry.desktop.dev`) and registers it. An app that Launch Services opens does not get the shell environment, so the script writes the settings into the bundle: the data directory (default `~/Library/Application Support/Perry Dev`), in-memory tokens, and the local CA of `deploy/.generated` if it exists. The log is `desktop.log` in the data directory. Run the script again after a code change. The header of the script lists the settings.

## TLS

The app trusts the built-in public roots and the OS roots. `SSL_CERT_FILE` replaces the OS roots with the file. You can also add the CA to the OS trust store and omit `SSL_CERT_FILE`.
