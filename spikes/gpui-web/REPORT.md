# GPUI web spike: report (WI-008)

Date of the tests: 2026-11-28. Host: Apple Silicon Mac, macOS 26, Chrome 157, display at 100 Hz, device pixel ratio 1 (and 2 with a forced scale factor).

## Recommendation

**Conditional GO.** The evidence supports a go for the next step (WI-015 and WI-017 planning). It does not yet support a final commitment. The human checks below are a **decision gate**: complete them before WI-017 starts.

- The same view code builds and runs on desktop (macOS) and in the browser (WebGPU).
- The web build needs **stable Rust 1.100.0**. It does not need nightly, threads or cross-origin isolation.
- The wasm file of this small app is **7.3 MB** (2.0 MB with Brotli, 2.8 MB with gzip). This is smaller than the claimed 16-24 MB for the same kind of build. The real UI will be larger.
- Scroll, stream, typing, paste, copy, resize and a simulated IME all work in Chrome. In the script test, no `requestAnimationFrame` interval was longer than 12 ms (see "Frame timing" for what this does and does not show).

The conditions:

1. A human must test real IME, trackpad scroll, Safari and Firefox before WI-017 starts (see "Human checks").
2. Static message text is **not selectable**. Perry must build its own selectable text for the message list, or accept the limit.
3. There is **no accessibility tree**. This is a known and accepted limit (design section 13.3).
4. gpui-kit does **not** fit "one Zed git revision" (see "gpui-kit"). Decide before WI-015: use GPUI alone with our own small widgets, or use gpui-kit with its `gpui-pre` snapshot for both targets.

The fallback (Leptos on `perry-client-core`) is still valid. Nothing in this spike made it necessary.

**Gate result (2026-11-28): GO for WI-017 on GPUI.** The human and agent checks in "Human checks" passed for desktop Chrome, desktop Safari and emulated mobile Chrome. Known limits: the IME first-key bug, no phone layout in the spike, Firefox not tested.

## What was built

`spikes/gpui-web` is a separate Cargo workspace. One crate `perry-gpui-spike`:

| File | Content |
|---|---|
| `src/app.rs` | The views: sidebar (40 sessions), message list (`gpui::list`, virtual, variable height), header, stream toggle. |
| `src/input.rs` | A multi-line prompt box. It has soft wrap, vertical scroll, selection, copy, cut, paste and IME hooks. It is adapted from Zed's `input.rs` example. |
| `src/data.rs` | 2,000 deterministic messages (text, code blocks, some CJK and emoji). The fake stream appends one word 30 times each second to the last message. |
| `src/lib.rs` | `run()` for both targets and the `wasm_bindgen(start)` entry. |
| `src/main.rs` | The desktop `main`. |
| `web/index.html`, `build-web.sh`, `serve.py` | The page, the build script and a local server. |
| `tools/` | Chrome driver scripts (`puppeteer-core`). They measure and test. |
| `probes/kit` | A probe that builds `gpui-kit` for wasm. |

Enter sends the prompt. Shift+Enter adds a line. A sent prompt adds a user message and an empty agent message. The stream then writes into the agent message.

## Pinned versions

| Item | Value |
|---|---|
| Zed git revision (main, 2026-11-27) | `11e4141daab052916566e2f617f128b15b5b7d1c` |
| Rust | `1.100.0` stable (`rust-toolchain.toml`) |
| `wasm-bindgen` crate and CLI | `0.2.129` (must match; from the Zed lock file) |
| `wasm-opt` | binaryen version 133 (`cargo install wasm-opt`) |
| gpui-kit (probe only) | git `5aedca6062d9531c7be80e97c577d72cf4569004`, uses crates.io `gpui-pre 0.3.14` (a snapshot of `zed@f126950`) |

Important details about the toolchain:

- Rust **1.99.1 does not build** the pinned revision (`trim_prefix` is unstable). Rust 1.100.0 is needed.
- `gpui_platform` and `gpui_web` run with `default-features = false`. This turns off the `multithreaded` feature, and the browser platform is then single-threaded (`WebPlatform::new(false)`). No nightly is needed.
- On macOS, `gpui_platform` needs the `runtime_shaders` feature when the Xcode Metal compiler is not installed. Without it the `gpui_apple` build script fails.
- Cargo reads `~/.gitconfig` with `insteadOf` rules. In this environment they rewrite GitHub URLs to SSH. `build-web.sh` sets `GIT_CONFIG_GLOBAL=/dev/null` and `CARGO_NET_GIT_FETCH_WITH_CLI=true` only when `PERRY_SPIKE_GIT_WORKAROUND=1`. A normal developer machine may not need this.
- `wasm-opt` must not get `--all-features`. That flag writes compact imports, and Chrome rejects the file (`Invalid import kind 127`). `build-web.sh` lists the features it needs.
- Zed's own Trunk setup was not used. A plain `cargo build` + `wasm-bindgen` + static page is simpler and gives full control. `trunk 0.16` on this machine is too old anyway.

## Build steps and times

| Step | Command | Time |
|---|---|---|
| Fetch Zed and check, cold | `cargo check` | about 2 min |
| Desktop debug | `cargo build` | 45 s (after the check) |
| Desktop release | `cargo build --release --bin perry-gpui-spike` | 99 s |
| Web release (cargo) | `./build-web.sh release` | 61 s for cargo (fat LTO, `opt-level = "z"`) |
| `wasm-opt -Oz` | in `build-web.sh` | 19 s |

The desktop release binary is **6.3 MB**.

## Size of the web build

Measured on the release build (`opt-level = "z"`, fat LTO, `panic = "abort"`). The wasm file includes 3 bundled fonts (about 0.6 MB).

| File | Raw | gzip -9 | Brotli -q 11 |
|---|---|---|---|
| cargo output `perry_gpui_spike.wasm` | 15.5 MB | – | – |
| after `wasm-bindgen` | 17.07 MB | 3.68 MB | 2.34 MB |
| after `wasm-opt -Oz` (shipped) | **7.33 MB** | **2.85 MB** | **2.04 MB** |
| JS glue `perry_gpui_spike.js` | 156 KB | 23 KB | 19 KB |

The claim "16-24 MB" matches an unoptimised build of a small app (15.5-17 MB here). With size options and `wasm-opt`, this app is 7.3 MB raw and 2-3 MB compressed. The real Perry UI will add code, so these numbers are a lower bound.

## Frame timing

Test: `tools/measure.mjs`. It starts a visible Chrome window, loads the release build and records `requestAnimationFrame` intervals. Scroll uses real mouse wheel events through the DevTools protocol (60 px steps, up and down).

| Condition | Duration | Frames | Median | p95 | p99 | Max | Frames > 20 ms |
|---|---|---|---|---|---|---|---|
| idle, stream on | 5 s | 500 | 10.0 ms | 11.5 ms | 11.8 ms | 12 ms | 0 |
| scroll, stream on | 6 s | 599 | 10.0 ms | 11.6 ms | 11.9 ms | 12 ms | 0 |
| idle, stream off | 3 s | 300 | 10.0 ms | 11.5 ms | 12.0 ms | 12 ms | 0 |
| scroll, stream off | 6 s | 600 | 10.0 ms | 11.6 ms | 11.9 ms | 12 ms | 0 |
| same, DPR 2 (forced) | 5-6 s | 300-600 | 10.0 ms | 11.6 ms | – | – | 0 |

Other numbers:

- Time from page load to a configured canvas: about 230 ms (localhost, release build).
- The HUD shows `render()` cost of 0.0-0.4 ms. This is only the element-building cost, not layout or paint.
- The stream ran at the expected rate (about 30 deltas each second).

Limits of this measurement. Read them before you trust the numbers:

- The numbers are `requestAnimationFrame` callback intervals. They do **not** measure frame duration, GPU time, presentation or visual smoothness. They only show that callbacks ran at the display rate. A browser performance trace was not recorded.
- The script does not check that the list moved or the stream ran in each sample. A separate run confirmed that the wheel scrolls the list (to message #1553). The HUD showed the delta counter rising with the stream on.
- The input was a mouse wheel from a script. A trackpad with inertia was not tested.
- The messages are plain text and a few code blocks. There are no images, tables or syntax colours.
- The list is virtual (`gpui::list`). A non-virtual list of 2,000 messages was not tested.
- An in-page preview tab (T3 preview) throttles `requestAnimationFrame` when it is hidden. Those early numbers were discarded.

## Behaviour tests

Chrome 157 on macOS, WebGPU. "Auto" means a script drove the test with the DevTools protocol.

| Test | Result | How |
|---|---|---|
| Both builds run | partial | Web: rendered and interactive (screenshots). Desktop: the process started and a window of the right size opened (checked with a window list). Nobody looked at the desktop window or used it. |
| Render, WebGPU | pass | `selected=BrowserWebGpu`. WebGL2 fallback was not forced. |
| Typing | pass | Auto. The hidden mirror textarea holds the typed text. |
| Multi-line input (Shift+Enter) | pass | Auto. |
| Soft wrap and scroll in the prompt | not tested | Code exists. Not exercised with long text. The prompt scrolls only to keep the cursor visible. It has no wheel handler and no auto-scroll during drag selection. |
| Paste (Cmd+V) | pass | Auto, with a real `paste` event (`commands: ["Paste"]`). |
| Select all and copy | pass | Auto. The clipboard text matched. |
| Submit with Enter | pass | A new message appeared at the end of the list. |
| Mouse wheel scroll | pass | Auto. The list moved to message #1553 from the end. |
| Window resize | pass | Auto. Canvas size followed the window. At DPR 2 the pixel size was 2x. |
| IME composition (Japanese) | partial | Auto, with `Input.imeSetComposition` and `Input.insertText`. Composition text and the commit showed correctly. This is **not** a real IME. Enter during composition, cancel and candidate selection were **not** tested. |
| CJK and emoji display | pass, after a fix | The bundled fonts have no CJK glyphs, so text showed as boxes. The `EmojiAndCjk` canvas fallback fixes this (the browser draws the glyphs). |
| Select text in the message list | **fail** | Drag then Cmd+C copied nothing. GPUI text elements are not selectable. |
| Accessibility tree | **none** | The tree has the canvas and one hidden textarea. No message text. |
| Trackpad scroll and inertia | pass | Human check (2026-11-28), physical trackpad. |
| Physical Retina display | pass | Human check (2026-11-28). |
| Real IME, Chrome (macOS Japanese Romaji) | pass, with notes | Codex computer-use check (2026-11-28). Composition showed as marked text. Space converted. Enter during composition committed and did not send. A second Enter sent. The agent's key input was interrupted once, so the Backspace and Escape results (a stray `k`) are not reliable. |
| Real IME, Safari and Chrome (macOS Japanese Romaji) | pass, with a known bug | Human check (2026-11-28) with a real keyboard: `nihongo` + Space + Enter gives `n日本語`. The first key goes in as plain text before the composition starts. Enter during composition commits and does not send. The user accepts this for now (English input is the main use). |
| Safari render, stream, typing | pass | Codex computer-use check (2026-11-28). |
| Firefox | not tested | Not installed. |
| Mobile Chrome (emulated, Pixel 7, 412x915) | pass, with notes | T3 browser (Chromium 152) at phone size (2026-11-28). WebGPU starts. A touch pan (pointer events of type `touch`) scrolls the list with momentum (GPUI gesture recognizer). The layout is the desktop layout: the fixed sidebar takes more than half the width. The real UI needs a phone layout. Real devices and the virtual keyboard were not tested. The user uses Chrome on mobile; iOS Safari and Firefox are out of scope for now. |

Findings from the tests:

1. **Paste.** On the web, `cx.read_from_clipboard()` always returns `None`. The browser delivers paste as a DOM event, and GPUI calls `EntityInputHandler::paste`. A key binding for paste hides the event. The prompt box does not bind paste on wasm. Copy and cut work through `write_to_clipboard`.
2. **IME Enter.** The prompt ignores Enter while text is marked (an IME composition). This was not tested. A return from the action may also consume the key event.
3. **DPR.** With Chrome's `Emulation.setDeviceMetricsOverride` the app drew at 2x size. With `--force-device-scale-factor=2` the canvas had 2x pixels and the layout was right. We think the first case is an emulation artifact, but we did not find the cause. A **physical Retina display** was not tested.
4. **Fonts.** The web platform has no system fonts. The app must bundle the UI font and the code font. The family `IBM Plex Sans` must be loaded before the first window, because the default text style uses it.
5. **Icons in gpui-kit.** On wasm, `gpui-kit`'s `Assets` downloads icon SVG files from an endpoint on demand. A self-hosted Perry must serve them.
6. **Message text is static.** There is no text selection, so a user cannot copy a part of a reply. This matters for a coding-agent UI.

## Desktop

- It builds and starts. A window of 1078x779 points opened. No panic or log output. This is all that was established.
- Release RSS after 8 s: 68 MB. Debug RSS: 75 MB.
- A screenshot could not be taken (no screen capture permission in this session). **A human must look at the desktop window.** The desktop code path uses the same views, so the web screenshots show the layout.
- No desktop interaction test was run.

## gpui-kit

| Question | Answer |
|---|---|
| Does crates.io `gpui` 0.2.2 build for wasm32? | **No.** `cargo check --target wasm32-unknown-unknown` fails in the `errno` crate ("target OS is unknown"). The claim is true. Use a Zed git revision. |
| Does crates.io `gpui-kit` 0.11.0 build on stable? | **No.** It pulls `wasm_thread`, which needs nightly (`#![feature]`). The published version has no `gpui-pre` or `web-threads` feature. |
| Does `gpui-kit` from git (`5aedca6`) build on stable? | **Yes**, with `default-features = false, features = ["gpui-pre", "component", "assets"]`. This turns off `web-threads`. It builds for wasm32 with Rust 1.100.0. |
| Does it use our Zed revision? | **No.** It uses the crates.io package `gpui-pre` (a snapshot of Zed), a different package from `gpui`. Types from the two are not interchangeable. A `[patch]` cannot unify them (the package names differ). One app can use only one of the two. |
| Size | The probe (one `Input` only): 28.0 MB after `wasm-bindgen`, **11.3 MB** after `wasm-opt`, 4.4 MB gzip, 3.1 MB Brotli. The probe and the app have different code and dependencies. The difference (about 4 MB) is **not** the exact cost of kit. A matched build was not made. |
| Does it run? | Not tested. The probe only compiles and measures size. Fonts and icons need setup (see finding 5). |

Design section 13.2 says "Use GPUI with gpui-kit components. Pin one Zed git revision". This is not possible as written. Choose one:

- **A. GPUI from the Zed git revision** (this spike). Our own small widgets: prompt box (done here), list, buttons. Full control of the revision. More work for widgets such as dialogs, menus and a markdown view.
- **B. gpui-kit with `gpui-pre`.** More ready widgets. Tied to the snapshot that kit pins. Larger wasm. Kit itself says wasm is "showcase-only" and not validated for full apps.

This spike leans to A for the first version and a re-check of B when WI-015 needs more widgets. This is a judgment, not a measured result. A third option, a fork of kit on the pinned Zed revision, was not tested.

## Risks

1. **No real IME or mobile test yet.** The web IME path (a hidden textarea mirror) exists in `gpui_web` and its history shows many fixes in Aug-Nov 2026. It may still have bugs with Safari, Android and iOS keyboards.
2. **Text selection.** Needs custom work for the message list.
3. **Moving target.** `gpui_web` changes weekly. We pin a revision, so we upgrade by choice, but every upgrade may break an API (for example `KeyBinding::new` no longer accepts `secondary-`).
4. **Rust version.** The pinned Zed revision needs Rust 1.100.0. The root workspace uses `stable`. The two toolchains may diverge. The spike has its own `rust-toolchain.toml`.
5. **Accessibility.** None. This also blocks screen readers and some browser tools and tests. Accepted in the design.
6. **Browser support.** WebGPU with a WebGL2 fallback. Older browsers may fail. Only WebGPU was tested.
7. **Size growth.** The real UI will add markdown, diff, settings and dialog code. The final size is unknown. This spike has no data for a good estimate. Measure it again in WI-015. Serve with Brotli.
8. **macOS build needs Metal or `runtime_shaders`.** `runtime_shaders` compiles shaders when the app starts. This costs some start time and was not measured.
9. **A single window.** The web platform supports one top-level window. Dialogs must be drawn inside it.

## Human checks

1. Real IME input (macOS Japanese and Chinese) in Chrome, Safari and Firefox: composition, candidate window position, Enter during composition.
2. Safari (desktop) and Firefox: load, WebGPU or WebGL2 fallback, paste, copy, scroll.
3. iOS Safari and Android Chrome: virtual keyboard, touch scroll, IME.
4. Trackpad scroll with inertia on a Retina display.
5. The desktop window: look at it and use it (typing, scroll, resize).
6. A very long conversation in a real session (images, markdown, diffs), because this test used plain text.
7. Behind a reverse proxy: Brotli, and a `Content-Type: application/wasm` header.

## How to reproduce

```sh
cd spikes/gpui-web
# one time (these install tools in ~/.cargo/bin; use `--root <dir>` to keep them local)
cargo install wasm-bindgen-cli --version 0.2.129 --locked
cargo install wasm-opt --locked          # then use WASM_OPT_BIN=~/.cargo/bin/wasm-opt
(cd tools && npm install)
# if ~/.gitconfig rewrites GitHub URLs to SSH, set PERRY_SPIKE_GIT_WORKAROUND=1 for build-web.sh
# and run cargo with GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true
# desktop
cargo run --release
# web
WASM_OPT_BIN=$HOME/.cargo/bin/wasm-opt ./build-web.sh release
python3 serve.py 8080 &                  # then open http://127.0.0.1:8080/
node tools/measure.mjs                   # frame timing and behaviour; opens Chrome
node tools/select-test.mjs               # text selection check
```

Note: the `cargo install wasm-bindgen-cli` step replaces an older `wasm-bindgen` in `~/.cargo/bin`.

## Review notes

A second model reviewed the code and this report. Fixed after the review:

- `selection_bounds_for_range` and `bounds_for_range` in `src/input.rs` now return one rectangle for each visual row (they returned one wrong rectangle for ranges over several rows).
- The frame timing text now says what `requestAnimationFrame` intervals show and what they do not.
- The size, gpui-kit, DPR and desktop statements are narrower. The recommendation is a conditional GO with the human checks as a gate.
- `build-web.sh` no longer changes the git config unless asked.

Not fixed (follow-up): no wheel scroll and no drag auto-scroll in the prompt box; Enter during a real IME composition is untested; no browser performance trace; no matched size comparison of kit; no test on a physical Retina display.
