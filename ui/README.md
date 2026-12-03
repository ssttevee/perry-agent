# Perry UI

This directory is a separate Cargo workspace. The root workspace does not list it. The pinned toolchain is Rust 1.100.0 (`rust-toolchain.toml`). The pinned Zed revision is in `Cargo.toml`.

## Crates

- `perry-ui`: views and widgets on GPUI. It has no native-only code. The web build (WI-017) will use it.
  - `model/`: view model logic with unit tests. It does not use GPUI. It includes `mailbox.rs` (the sidebar model), `panel.rs` (the tab model of the right panel) and `local_settings.rs` (the typed local settings store).
  - `theme.rs`: the tokens of `docs/design-v2.md` 9.5 (light and dark), `ThemeChoice` (Light, Dark, System) and `theme::apply`. `System` follows the window appearance (GPUI reports it on the desktop and on the web). The choice is the local setting `theme.choice`. Use `theme(cx)` in a view and never write a color value in a view.

  GPUI note: a hover or group-hover style must not change `display` (`hidden()` and `flex()`). GPUI reads the hover state in prepaint and again in paint. A child that is skipped in prepaint but drawn in paint panics ("must call prepaint before paint"). On the web this looks like a hang. Show and hide with `invisible()` and `group_hover(.., |s| s.visible())`, and put the two parts on top of each other with `absolute()`.
  - `assets.rs`: the GPUI `AssetSource` with the Lucide icons in `assets/icons/` (ISC license, `LICENSE` next to them). The icons are in the binary, so the same source works on the desktop and on wasm. To add an icon, copy the SVG from the `lucide-static` package and add one line to `ICONS`. Use `widgets::icon("name")` in a view.
  - `widgets/`: the text input, selectable text, buttons and the `icon` helper. `widgets/context_menu.rs` is the context menu (right-click, long press): `open_on` on an element gives the position, the view keeps an `Option<ContextMenu>` (`PerryApp::open_context_menu`) and `Escape` closes it. `place` keeps it inside the window.
  - `views/`: the root view and the bridge to the client store (`store_model`). Each module has a doc comment with its interface:
    - `shell.rs`: `PerryApp` (layout, dialogs, notices) and the calls of the router.
    - `router.rs`: `MainView` (`Session`, `Draft`, `Settings`). Use `open_session`, `open_draft` and `open_settings(target, section)` of `PerryApp`. All three go through the unsaved-text guard.
    - `sidebar/`: one entry point, `sidebar::render` (and `render_overlay` for the popovers). `switcher.rs` is the workspace switcher, `header.rs` the search, project filter and "New session" row, and `mailbox.rs` the Active rows and the Working and Settled shelves. `model/mailbox.rs` has the grouping, sorting, search and filter logic without GPUI. The rules of the groups are in `perry_client_core::mailbox_state`. The current workspace, the project filter of each workspace and the shelf state are local settings. `PerryApp::new_draft` (`mod+n`), `settle_open_session` (`mod+shift+s`) and `open_manage_servers` are the calls for other items.
    - `session/`: the session view. `transcript.rs` has the rows and `prompt_box.rs` has the prompt box. `details.rs` is the thread details popover (WI-073): the button is in the top bar, and the popover shows the title, status, model, project, worktree, git status, parent, the children (a list that scrolls) and the actions by role. The view has no bar under the title now.
    - `panel/`: the frame of the right panel (40 px tab bar, "+" menu, 4 px resize handle) and one render entry for each tab kind (`files`, `file`, `delegate`, `chat`, `terminal`). `chat.rs` is the side chat tab (a session pane with a prompt box and the "Open in main view" bar) and the "Side chat" call (`start_side_chat`, from the top bar and the "+" menu). `children.rs` opens a child in its tab (the list of the children is in the details popover, `model/children.rs` has the rows). `render_tab` picks one. The `files` and `file` entries show the changed files of a session and one file diff (WI-038). The other entries show a placeholder until their items (WI-036, WI-041) fill them in. The width (360 px to 70 % of the window) and the open flag are local settings (`panel.width`, `panel.open`). Below 980 px the panel is a sheet over the main column. Below 700 px it is a full-screen sheet.
    - `settings/`: the settings view (design section 5). A 240 px navigation and one section at a time: App (General with the theme, Servers with add, rename, sign in, sign out, remove), Workspace (General with the runner and "Recreate runner" for admins, Members, Projects, Schedules, Config files, Secrets, and Model providers, which edits the providers of `models.json`, `model/providers.rs`, WI-139; a provider with "No key needed" gets the placeholder `apiKey` "none", and a provider with no key at all gets a warning, WI-140; a new provider discovers its models and is stored in `perry-providers.json`, `model/discovery.rs`, WI-141) and Instance (Global config, admins only). `SettingsTarget::App` needs no server. `common.rs` has `section_card` and `settings_row` (one column below 512 px). On a narrow window the navigation is a list page and a section is a second page with "Back". `model/settings.rs` has the logic without GPUI (rights, request building, the config editor state, error text).
    - `dialogs.rs`, `modal.rs`: the dialogs.
  - Layout (`shell.rs`): sidebar 256 px, main column with a 52 px top bar (title, "Thread details" button, panel toggle), right panel. The settings view hides the sidebar and has a "Back" button. Keys: `mod+alt+b` (panel), `mod+,` (settings), `mod+n` (new draft), `mod+shift+s` (settle or unsettle the open session), `Escape` (`CloseOverlay`: close the topmost dialog or popover, else go back from the settings with the unsaved-text guard, else the key goes on to the focused view). `Tab` and `Shift+Tab` move the focus between the fields of a dialog (key context `Modal`) and stay inside it. Links in markdown open with `Host::open_url` (only `http`, `https` and `mailto`). `Host::utc_offset_minutes` gives the local time zone for the times in the transcript.
  - Local settings: `views::local_settings(cx)` gives the typed store. A feature defines its own `SettingKey`. The host supplies the storage (`Host::local_settings`): desktop uses a table in the SQLite client cache, web uses `localStorage`. A read that fails gives the default.
- `terminal` (`perry-terminal`): a terminal on libghostty-vt. `Palette` has the default text, background, cursor and selection colors and the 16 ANSI colors (`Palette::light()`, `Palette::dark()`). `TerminalView::set_palette` changes them at once. `perry_ui::theme::Theme::terminal_palette` builds the palette from the theme, and the terminal tab applies it at each render, so a theme change reaches an open terminal. `TerminalModel` has no transport and no GPUI (feed, resize, keys, paste, scroll, selection, `Frame`). `TerminalView` draws it in GPUI and emits `TerminalEvent` (`Input`, `Resize`, `Title`). See "Terminal" below.
- `desktop`: the native entry point. It owns the tokio runtime, the SQLite cache and the OS keychain.
- `fixture`: a fake Perry server for tests and manual runs.

## Terminal

`perry-terminal` uses `libghostty-vt` from https://github.com/uzaaft/libghostty-rs at the git revision in `terminal/Cargo.toml`. This revision is the first with `wasm32-unknown-unknown` support. The crates.io release 0.2.2 does not have it. The build script of `libghostty-vt-sys` builds a Zig static library, so **every build of `ui/` needs Zig 0.17** (the native build, `cargo test` and the wasm build). It also fetches the pinned Ghostty source with `git`, and Zig fetches the Ghostty packages. A cold build needs the network once.

Zig setting:

- Put `zig` on `PATH`. On the dev machine: `export PATH="<zig dir>:$PATH"`. Or set `ZIG=/path/to/zig`.
- Offline builds: set `GHOSTTY_SOURCE_DIR` to a checkout of Ghostty at the commit that `libghostty-vt-sys/build.rs` pins, and `GHOSTTY_ZIG_SYSTEM_DIR` to a prepared Zig package directory.
- `LIBGHOSTTY_VT_SYS_OPTIMIZE` (`ReleaseSmall`, `ReleaseFast`, ...) and `LIBGHOSTTY_VT_SYS_CPU` set the optimize mode and the CPU model of the Zig build.
- The server image installs Zig 0.17 in the web stage (`docker/server/Dockerfile`, with a SHA-256 check). `scripts/check-all.sh` stops with a clear message when Zig 0.17 is missing.

Fonts: `perry-ui` bundles the four faces of Lilex 2.601 (regular, bold, italic, bold italic; OFL license in `perry-ui/assets/fonts`). The font loader in `perry-ui/src/views/mod.rs` registers them on the desktop and on the web. `perry_terminal::DEFAULT_FONT_FACES` has the same bytes for a host that does not use `perry-ui`.

Box-drawing and block characters (U+2500 to U+259F) are not drawn from the font. `perry_terminal::boxdraw` maps them to rectangles and lines that fill the cell. The view snaps the cell edges to whole pixels, so the shapes join between rows and columns. Round corners use square corners, and the diagonals are strokes.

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

## Check the web scale at phone width

`web/scripts/check-mobile-scale.mjs` checks that a tap and a mouse click on the sidebar button
open the drawer at 390x844 with device pixel ratios 1, 2 and 3. Chrome device mode can use a
ratio that is not the ratio of the screen. This caused the bug that the script finds.

1. Start Chrome with remote debugging: `open -na "Google Chrome" --args --remote-debugging-port=9333 --user-data-dir=/tmp/perry-chrome`.
2. Open the page once and accept the certificate and the sign-in if the stack needs them.
3. Run `node web/scripts/check-mobile-scale.mjs https://perry.localhost:9443` (Node 22).

The script prints `PASS` or `FAIL` for each ratio and input type. It exits with 1 if one check
fails. Set `DPRS=1,3`, `BUTTON=x,y` (a fixed point in CSS px; the default is the visible button) or `SHOTS=<dir>` to change the run or to keep the
screenshots. The script compares screenshots, so run it with a session list that has some content.

## Run the web build against a fixture

The web build needs a server that signs it in. `web/scripts/serve-fixture.mjs` serves `web/dist` and forwards `/api/` to a fixture server with the fixture token:

1. `ui/web/build-web.sh release` (the debug build has an `env` import that Chrome does not resolve).
2. `cargo run -p perry-fixture -- 7701`.
3. `node web/scripts/serve-fixture.mjs 7800 http://127.0.0.1:7701`, then open `http://127.0.0.1:7800/`.

## Run the app against fixture servers

1. Start two fixture servers: `cargo run -p perry-fixture -- 7701 7702`.
2. Seed a data directory: `PERRY_DATA_DIR=/tmp/perry cargo run -p perry-desktop --example seed_servers -- "A=http://127.0.0.1:7701" "B=http://127.0.0.1:7702"`.
3. Start the app: `PERRY_DATA_DIR=/tmp/perry PERRY_CREDENTIALS=memory cargo run -p perry-desktop`.
4. Open the workspace switcher (the button at the top of the sidebar). Press "Sign in" for each server, or open the settings (the gear at the bottom of the sidebar, or `mod+,`), then App > Servers. The fixture signs in at once.

"Manage servers…" in the switcher opens App > Servers. The "Global config" button of a server (App > Servers) and the Instance group open the global config layer. They need an instance admin.

The fixture knows the roles of the server. In a test, call `FixtureServer::set_role(Some("editor"))` (`owner`, `editor`, `viewer`, or `None` for an admin who is not a member), `set_admin(true)` and `set_sync_pending(true)`. The fixture follows the rules of the real server: 400 messages for a bad `settings.json`, path or secret name, 409 for "Run now" while a run is open, `x-perry-sync` headers, and hidden `perry.*` secrets. It has no call that returns a secret value.

You can also add the servers in the app with "Add server" (App > Servers). A prompt with the word `tool` runs a fake tool call. A prompt with the word `ask` sends a confirm request.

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

## Release packages (desktop)

`scripts/release/desktop-macos.sh`, `desktop-linux.sh` and `desktop-windows.ps1` build the desktop packages (`.dmg`, `.tar.gz`, `.zip`) into `dist/`. `.github/workflows/desktop.yml` calls them. See `docs/work/WI-103-desktop-packages.md` for the details. The icon files are in `assets/icon/` (`scripts/release/make-icons.sh` makes them from the SVG).

The release app writes its log to `desktop.log` in its data directory (macOS: `~/Library/Application Support/dev.perry.Perry`, Linux: `~/.local/share/perry`, Windows: `%APPDATA%\perry\Perry\data`). `PERRY_DATA_DIR` changes the directory. Tokens go to the OS credential store (macOS Keychain, Windows Credential Manager, Linux Secret Service). `PERRY_CREDENTIALS=memory` keeps them in memory.
