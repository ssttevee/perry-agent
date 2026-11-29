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

### Plan (codex gpt-6.1-terra, high effort)

1. Prove the toolchain first: add `terminal` to the `ui/` workspace, pin `libghostty-vt` to one full git revision, and run a minimal native and a `wasm32-unknown-unknown` build before the view.
2. Model in `ui/terminal/src`: `model.rs` (terminal, render state, output callback), `input.rs` (key and paste encode), selection, `view.rs` and paint, `lib.rs`. Ghostty handles are `!Send`, so keep them on the UI thread. Copy `WRITE_PTY` bytes in the callback and deliver them after the call. Use `thiserror`.
3. View: update the render state after feed, resize and scroll. Group cells into runs of one style. Paint backgrounds with `paint_quad`, text with `ShapedLine`, at cell-aligned positions. Wide cells and their spacer are one glyph. Compute columns and rows from the view bounds and the font metrics, and notify the caller only when they change. Wheel scrolls the viewport, a drag selects, copy uses the GPUI clipboard.
4. Input: map `gpui::Keystroke` to key code, modifiers and action. Give printable text separately. Update the key encoder from the terminal modes before each encode. Use the paste encoder with the bracketed paste mode.
5. Demos: PTY code in a desktop example only (non-wasm dev dependencies). A `#terminal-demo` route in `ui/web` with a checked-in deterministic capture (colors, CJK, scrollback, a full-screen program).
6. Wasm: register the Web Crypto random source before the first terminal. Compare the release wasm (raw, gzip, Brotli) with a baseline built by the same tools. Feed 1 MiB in Chrome and check the final screen. If the static link fails: look for duplicate compiler-rt and `memcpy` symbols, align the Zig, Rust and `wasm-opt` features (SIMD, bulk memory), then use the section 8.4 fallback.
7. Repeatable builds: document the Zig PATH, add a pinned Zig 0.17 archive with checksums for each Docker architecture, make `check-all.sh` check for Zig, document `GHOSTTY_SOURCE_DIR` and `GHOSTTY_ZIG_SYSTEM_DIR`.
8. Verify: fmt, clippy, tests, wasm check, `build-web.sh release`, `check-all.sh --docker`, desktop and Chrome checks. Record the results here.
