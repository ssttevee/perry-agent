# WI-040: libghostty terminal view (spike and gate)

- Status: done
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

### Gate result (2026-11-28)

**Desktop: yes (code and unit tests; the shell window needs a manual check). Web: yes.**

- Static link into the wasm file works at the first try. No duplicate-symbol error, no feature mismatch. The Zig archive builds as `wasm32-freestanding` (build script of `libghostty-vt-sys`) and links into the same Rust wasm. The section 8.4 fallback (official `ghostty-vt.wasm` through JavaScript) was not needed and was not built.
- Binding: `libghostty-vt` from `uzaaft/libghostty-rs` at rev `4466c0f45f51f964f86d1974a50502dbec7cb0de` (crate version 0.2.1 on master; it pins Ghostty `573c4a21e0`). Zig 0.17.0 (`<zig dir>`). The random source is `libghostty_vt::sys::SECURE_RANDOM_SOURCE` with Web Crypto (`perry-terminal/src/random.rs`). `TerminalModel::new` installs it before the first libghostty call.
- Wasm size (release build with `build-web.sh release`: `opt-level = "z"`, fat LTO, `wasm-opt -Oz`; same tools for both):

  | | raw | gzip -9 | Brotli -q 11 |
  |---|---|---|---|
  | before (no terminal) | 8,407,346 | 3,284,185 | 2,342,125 |
  | after (terminal and demo) | 9,212,100 | 3,600,872 | 2,515,183 |
  | change | +804,754 (+9.6 %) | +316,687 | +173,058 |

- Feed speed in Chrome 158 (Apple M1 Pro, macOS 26, release build, WebGPU): 1 MiB of colored output (about 10,000 lines with SGR colors and wide characters, 16 KiB chunks) feeds in 14.2 to 15.0 ms, about 70 MiB/s. The test counts the feed only (VT parse and state), not the paint. The final screen is correct (`BENCH-END` on the last row). Run it with `index.html#terminal-demo-bench`; the result is in the `data-terminal-bench` attribute of `<html>`.
- Chrome checks (visible Chrome with `puppeteer-core`, screenshots read by the agent): `#terminal-demo` shows the recorded `vim` session at 80x24 with syntax colors, inverse status line and cursor. `#terminal-demo-text` shows 16, 256 and true colors, underline, curly underline, strikethrough, inverse, CJK and emoji at two cells, and the scrollback. The mouse wheel scrolls the scrollback. A mouse drag selects (cells highlighted).
- Unit tests (native): `cargo test -p perry-terminal` has 18 tests: text and colors, inverse, wide characters, resize and pixel size, reset, replies (`WRITE_PTY`) to a handler and to a queue, key encoding (cursor keys mode, Ctrl, Alt, Shift, Unicode), bracketed paste, selection text, selection cleared by output, scrollback and selection in a scrolled viewport, alternate screen and title, key mapping, and the recorded capture (a real `vim` screen and the text part).
- Checks: `scripts/check-all.sh` passes (root and `ui/`: fmt, clippy, tests, wasm check). `scripts/check-all.sh --docker`: the server image builds (the web stage installs Zig 0.17.0 for arm64 with a good checksum, builds the wasm and puts it in `/usr/share/perry/web`). The runner image step failed in the first run with compile errors in `perry-runner` about `delegate` and `RunnerToServer::Request`. These errors are not from this item: both Dockerfiles share the cache mount `/src/target` with the builds of parallel agents, and cargo reused a `perry-protocol` artifact of another branch. A build of `docker/runner/Dockerfile` with own cache ids (a copy of the file with `id=` on the three cache mounts) passes. The cache mounts need an `id` that includes the branch or the checkout when many agents build in parallel on one Docker host.

### What was done

- `ui/terminal` (`perry-terminal`): `TerminalModel` (feed, reset, resize, key encode, paste encode, scroll, selection to text, `WRITE_PTY` output handler or queue, a plain `Frame` of resolved cells), `key_input` (GPUI keystroke to libghostty key), `TerminalView` (GPUI element: cell grid, text runs per row, backgrounds, colors, bold, italic, underline kinds, strikethrough, faint, inverse, wide characters at cell-aligned positions, cursor shapes with a hollow cursor when unfocused, selection overlay, wheel scroll, drag selection, triple click selects a row, copy and paste, Shift+PageUp and Shift+PageDown, size in cells from the view size and the font advance, IME text input handler). The view emits `TerminalEvent::{Input, Resize, Title}`. It has no transport.
- Desktop demo: `cargo run -p perry-terminal --example shell` (a PTY with `portable-pty`, in the example only).
- Web demo in `ui/web/src/terminal_demo.rs`: hashes `#terminal-demo`, `#terminal-demo-text` and `#terminal-demo-bench`. The recorded stream is `ui/terminal/demo/capture.bin` (made by `record.py`, with a real vim session). `ui/terminal/.gitattributes` marks it binary (the repo has `core.autocrlf=input`, which would change the CR bytes).
- `docker/server/Dockerfile` web stage installs Zig 0.17.0 with a SHA-256 check for amd64 and arm64. `scripts/check-all.sh` stops early when Zig 0.17 is missing. `ui/README.md` documents the Zig PATH, `ZIG`, `GHOSTTY_SOURCE_DIR`, `GHOSTTY_ZIG_SYSTEM_DIR`, the demos.
- Code review (codex gpt-6.1-terra, high): 3 findings, all fixed in `terminal: fix selection clear, cell size updates and web copy key`: (1) `feed` cleared the model selection but not the selection that libghostty holds, so the old cells stayed marked; (2) on the web the copy key used `target_os` and not the browser platform, so Cmd+C was not bound on macOS browsers (the view now asks `navigator.platform`); (3) `resize` skipped the libghostty call when only the cell pixel size changed.

### What was not done

- The desktop shell window was run only as a smoke test (opens, runs 4 s, exits; no crash). The agent could not take a screenshot of the window (no screen capture right). The orchestrator or the user must check it by hand: type, `ls --color`, `vim`, resize the window, select and copy, scroll.
- Mouse reporting to programs (modes 1000 to 1006) and the wheel as arrow keys on the alternate screen are not implemented. The view ignores the wheel when the program tracks the mouse or uses the alternate screen. The libghostty mouse encoder is ready for this.
- IME composition preview is not drawn (the text input handler sends committed text only).
- The selection clears when output arrives (xterm style). Word selection (double click) is not implemented; a triple click selects a row.
- Dirty-row painting: the view reads the whole frame at each paint. At 80x24 this is cheap. A big grid needs dirty rows (the render state has them).
- The font: only `Lilex-Regular` is bundled. Bold and italic show as the regular face in the web build (no synthetic bold). Bundle the bold and italic faces in WI-041 or WI-042.
- Box-drawing and block characters (U+2500 to U+259F) use font glyphs. With a 1.3 line height the vertical lines do not join between rows. A terminal usually draws them as quads.
- No test of the view in GPUI test context (the model carries the logic). The view code is checked in Chrome only.

## Follow-ups

- WI-041: use `TerminalView` in the right panel; wire `Input` and `Resize` to the terminal client; call `reset` before a replay; register the copy and paste keys (`perry_terminal::bind_keys`); load the font once (perry-ui loads `Lilex-Regular`; `DEFAULT_FONT_BYTES` is for hosts that do not).
- Bundle bold and italic faces of the terminal font (web).
- Draw box-drawing and block characters as quads.
- Mouse reporting (libghostty mouse encoder) and the alternate screen wheel.
- Double click selects a word; keep the selection when output arrives below it.
- Dirty-row painting and a paint benchmark for heavy output (the feed itself is 70 MiB/s).
- Use a crates.io release of `libghostty-vt` when one has `wasm32-unknown-unknown` support, and drop the git rev.
