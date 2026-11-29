# WI-040: libghostty terminal view (spike and gate)

- Status: in-progress
- Wave: 8
- Depends on: —
- Path: `ui/terminal` (new crate `perry-terminal`), `ui/Cargo.toml`, `ui/web`, `docker/server`, `scripts/check-all.sh`
- Branch: ssttevee/libghostty-terminal-view

## Goal

Prove that libghostty-vt works in GPUI on the desktop and in the wasm build, and make a terminal view that WI-041 can use. See `docs/design-v2.md` sections 8.3 and 8.4.

## Scope

- Add the crate `ui/terminal` (`perry-terminal`) to the `ui/` workspace (this item may edit `ui/Cargo.toml`). Use `libghostty-vt` from https://github.com/uzaaft/libghostty-rs at a pinned git revision. Zig 0.17 is at `<zig dir>/zig` on the dev machine; document the `PATH` setting. Do not install tools globally.
- A transport-free terminal model: `feed(bytes)`, `reset()`, `resize(cols, rows)`, key and paste encode to bytes, scroll, selection to text, and an output callback for the replies of the terminal (`WRITE_PTY`).
- A GPUI view: the grid with text runs for each row, colors, bold, italic, underline, inverse, wide characters, the cursor, mouse wheel scroll, selection and copy, the size in cells from the view size and the font metrics, and focus and key input.
- A demo: a desktop example that runs a local shell through a PTY in the example only, and a web demo page (in `ui/web`, behind a URL hash or a feature) that feeds a recorded byte stream (colors, a full-screen app such as a `vim` or `htop` capture).
- Web: link libghostty-vt into the wasm file, register the secure random source, and check the wasm size. Add Zig 0.17 to the web stage of `docker/server` and to `scripts/check-all.sh`.
- Gate: write the results in the log (desktop: works or not; web: works or not, wasm size change, feed speed for 1 MB of output). If the static link fails on the web, try the fallback of section 8.4 and report.

## Acceptance criteria

- Unit tests of the model (feed text and colors, resize, key encode, selection text) on the native target.
- The desktop demo runs a shell (manual check by the orchestrator or the user).
- The web demo shows the recorded stream in Chrome (check with the browser tools of the orchestrator).
- `ui/` passes fmt, clippy and tests, and the wasm check. The server image builds.

## Log
