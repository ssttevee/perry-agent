# Research: fabrum as the Perry UI layer

Date: 2026-12-01. Author: research sub-agent. Status: report for the user.

fabrum is the user's Zig UI library (`~/Documents/Projects/zig-layout`, remote `ssttevee/fabrum`). This report asks if fabrum can replace GPUI in `ui/`.

Paths like `fabrum:src/app/platform.zig:112` mean a file in the fabrum repository. Paths like `perry:ui/Cargo.toml:6` mean a file in this repository. Guesses carry the word "guess".

## 1. Summary

- **Recommendation: adopt later.** Do not start a migration now. Re-evaluate after the milestones in section 8.
- fabrum is a real, tested library, but it is young. One author made 218 commits in two bursts (Sep to Oct 2025 and Oct to Nov 2026). The last commit is 2026-11-07.
- fabrum covers macOS well and Linux GTK 4 and Windows in part. It has **no web platform** and **no Android**. Perry needs the web (wasm, PWA, GitHub Pages) as a first-class target.
- The three biggest gaps for Perry are: (1) no rich text and no text selection in drawn text, (2) no list virtualization, (3) no web platform.
- The language change is cheap at the build level. Perry already needs Zig 0.17 for `libghostty-vt`, and fabrum needs the same version.
- The boundary to Rust is the main cost. Keep `perry-client-core` in Rust behind a narrow C ABI. Do not port it to Zig.
- A full port is large. Guess: 70 to 90 work items, close to the 76 UI items that Perry has done so far.
- A partial adoption (one view, or one window) is **not** practical. fabrum and GPUI each own the window and the event loop.

## 2. What I ran

All commands used caches outside the fabrum directory. fabrum stayed clean (`git status` was empty after each run).

- `zig build test --cache-dir <scratch>/fab-cache --prefix <scratch>/fab-out` with `ZIG_GLOBAL_CACHE_DIR=<scratch>/fab-global` and Zig 0.17.0. Result: exit 0, 102 of 102 steps passed. Tests that need a desktop (`test-windows`, `test-overlays`, Win32 tests) are not in this step.
- `zig build examples -Doptimize=ReleaseSmall` with the same caches. Result: the AppKit `counter` is 554 KB, `headless` is 475 KB, `layout-only` is 380 KB.
- A **wasm probe** (new, in the scratch directory, not in fabrum): a 25-line program with fabrum `.platform = .none`, target `wasm32-freestanding`, `ReleaseSmall`. It builds a runtime, runs one frame of a view with a text and a drawn button, and returns the number of render commands. Result: 155 KB `probe.wasm`. Node loaded it with no imports and `start()` returned 4 commands. The probe needed one fix: a `std_options.logFn` that does nothing, because the default log uses `std.Io.Threaded`, which does not compile for freestanding.
- A **frame benchmark** (new, in the scratch directory): headless runtime, native `ReleaseFast`, Apple arm64, 736 x 900 viewport. Each row is a box with two wrapped texts (heuristic text measure, no real font, no drawing, no view change between frames, so measure caches are warm). Rows are nested in groups of 200 because `max_breadth` is 256.

| Rows | Avg time of `frame` + `damage` | Render commands |
|---|---|---|
| 100 | 0.08 ms | 303 |
| 500 | 0.57 ms | 1,503 |
| 2,000 | 7.2 ms | 6,003 |
| 10,000 | 38 ms | 30,003 |

  The cost is linear and the view runs again for every row on each frame. Real fonts, real drawing and cold measure caches add to it. A streaming session at 30 Hz would need row windowing in the app (guess).

I did not run the GUI examples. I did not test GTK on Linux or Win32. Claims about them come from the docs and the code.

## 3. What fabrum is

### 3.1 Size, maturity, activity

- About 32,000 lines of Zig in `src/`, 109 `.zig` files and 153 tracked files in total. 527 `test` blocks in `src/`, `test/` and `examples/`.
- 218 commits by one author. 9 in 2025-09, 13 in 2025-10, none until 2026-10 (194), 2 in 2026-11. Last commit 2026-11-07, 24 days before this report.
- No `TODO` or `FIXME` in `src/`. Open work is in the docs ("N3" list at `fabrum:docs/hybrid-design.md:1511-1514`, "Known gaps" at `fabrum:README.md:232`).
- No CI (`.github` is absent). Windows tests need a desktop and are run by hand (`fabrum:docs/platforms.md:197-411`).
- The README says "Status: early ... the API still changes" (`fabrum:README.md:9`). The version is `0.0.0` (`fabrum:build.zig.zon:4`).
- Related repos by the same author: `fabrum-kitchen` (demo, last commit 2026-11-12), `fabrum-renderer-z2d` (1,415 lines, 2026-11-11), `fabrum-renderer-thorvg` (625 lines), `fabrum-platform-inkview` (e-reader platform).
- One dependency: `zg` for Unicode segmentation (`fabrum:build.zig.zon:6-10`). Minimum Zig is 0.17.0 (`fabrum:build.zig.zon:5`).

### 3.2 Architecture

```
component (State, Msg, update, view)
        fabrum.app  runtime: views, messages, input, focus, scroll, timers, tasks
        fabrum.layout  Clay-like box layout, render commands, damage
platform: AppKit | GTK 4 | Win32 | none (host owns loop and pixels)
renderer: Quartz | Cairo | Direct2D | z2d | ThorVG
```

- **Layout engine.** `fabrum.layout` takes nested boxes sized `fit`, `grow`, `percent` or `fixed`. Widths settle first, so text wraps at the width it gets. It makes `RenderCommand`s and `Damage` regions (`fabrum:README.md:~300-308` (the namespace table), `fabrum:docs/layout.md`). It has floating units with `z_index` (`fabrum:docs/layout.md:242-262`).
- **Component model.** Elm style. `State`, `Msg`, `update` (the only place where state changes) and `view` (const state, describes the whole screen each frame) (`fabrum:README.md:49-90`). Elements have keys. A keyed reconciler matches frames.
- **Native variant approach.** The platform owns the window, the event loop, the menus, the dialogs, the clipboard and the standard controls. fabrum owns one host view per window and lays out native controls and drawn content in one tree (`fabrum:docs/hybrid-design.md:1-45`, `:60-85`). A native control is a box whose size comes from the control (`Backend.measure`, `fabrum:docs/hybrid-design.md:100-135`). Drawn content stacks with native views through "canvas layers" (`fabrum:docs/hybrid-design.md:200-240`). Widgets are native where the platform has them and drawn otherwise (`app.widgets` and `app.drawn`; `fabrum:docs/app.md:428-480`).
- **Controlled values.** fabrum writes a model value into a native control only when it differs from what the control last reported, and never while an input method has marked text (`fabrum:docs/hybrid-design.md:180-215`). This is the right rule for IME.
- **Rendering.** Quartz on AppKit, Cairo and Pango on GTK, Direct2D and DirectWrite on Win32 (`fabrum:docs/platforms.md:197-199`). The `none` platform has a portable pixel renderer (z2d, pure Zig) or your own.
- **Event and state model.** Messages go through one queue. Handlers are plain values. Other threads post messages with `Runtime.poster()` (`fabrum:docs/platforms.md:521-523`). Background work uses `Task` and `Update.run` (`fabrum:src/app/task.zig:12`).
- **Threading.** The runtime is single-threaded (UI thread). `poster()` is the only thread-safe entry. A cross-thread post needs an allocator that supports concurrent use (`fabrum:docs/platforms.md:~640-643`).
- **API style.** Imperative-looking builder calls (`ui.open(key, .{...})`, `defer ui.close()`, `ui.print`, `widgets.button(ui, key, .{...})`) inside a pure `view`. Compile-time checks give clear errors. Tests run with `app.testing.Harness`, with no window (`fabrum:docs/app.md:783-814`).

### 3.3 Text and input in fabrum (relevant for Perry)

- A text unit has one style: family, weight, size, color (`fabrum:src/layout/text.zig:36-37`). I found no inline runs, no rich text and no attributed string.
- Drawn text is not selectable: "does not implement text selection" (`fabrum:docs/app.md:462`). A native `label` can be `selectable` (`fabrum:docs/app.md:453`). Selection works inside one label only.
- Drawn text editing uses `TextEditor` with grapheme and word moves, undo and a clipboard. It supports IME `preedit` (`fabrum:src/app/text_editor.zig:24`, `fabrum:src/app/drawn.zig:559`). The README "Known gaps" line still says that composition is not shown (`fabrum:README.md:232`). The code and `fabrum:docs/platforms.md:252-258` show that Win32 now does it. The README is out of date (guess: it was not updated after 2026-10-23).
- No right-to-left text and no IME reconversion (`fabrum:docs/platforms.md:258`).
- No list virtualization: "every declared row consumes layout capacity and work" (`fabrum:docs/guides/layout.md:142`). `Context.Config.units` defaults to 1024. `max_breadth` is 256 and a larger breadth is an assertion failure (`fabrum:src/layout.zig:570-586`). My benchmark needed nested groups for this reason.
- Custom drawn content: `layout.Content` with measure and fingerprint. "There is no universal path command or canvas callback"; each renderer must know the content type (`fabrum:docs/guides/custom-content.md:100-112`).

## 4. Platform coverage

| Target | Status | Evidence |
|---|---|---|
| macOS | **Supported** | AppKit platform, Quartz renderer. `Works` in `fabrum:README.md:226`. `fabrum:src/app/platform/appkit.zig` (1,508 lines) and `appkit/shell.m` (2,282 lines). Real input and Kotoeri IME were tested (`fabrum:docs/hybrid-design.md:214-215`). I ran the tests and the `counter` build. |
| Windows | **Partial** ("initial implementation") | `fabrum:README.md:229`, `fabrum:docs/platforms.md:23`. Win32 controls and Direct2D. About 4,800 lines (`win32.zig`, `win32/shell.zig` and others). Many desktop-only regression tests exist, but no CI and "full AppKit/GTK parity is follow-up work" (`fabrum:docs/platforms.md:211-212`). No real installed IME was tested (`fabrum:docs/platforms.md:271-272`). Cross-DPI is unverified. |
| Linux, X11 and Wayland | **Partial, unverified on Linux** | GTK 4 platform and Cairo renderer (`fabrum:src/app/platform/gtk.zig`, 1,250 lines, and `gtk/shell.c`, 1,972 lines). The design record says it ran only on macOS with Homebrew GTK, and that "GTK's X11 and Wayland backends and AT-SPI weren't exercised" (`fabrum:docs/hybrid-design.md:1485-1488`). Real-input checks on Linux are the first item of "N3" (`fabrum:docs/hybrid-design.md:1511`). X11 or Wayland is whatever GTK picks; fabrum has no code for either. Needs a system GTK 4. No SVG in Cairo (`fabrum:README.md:234`). |
| Web, wasm in a browser | **Missing as a platform; feasible** | `native` on wasm resolves to `.web`, which is a compile error (`fabrum:src/app/platform.zig:112`, `fabrum:docs/platforms.md:24`). But the `none` platform builds and runs on `wasm32-freestanding`: my probe (155 KB) ran in node. What is missing: a browser host (canvas or DOM), a renderer for it, fonts or a text measure import, an IME mirror, a clipboard, a loop on `requestAnimationFrame`, and touch input. z2d is pure Zig and may build for wasm (README claims "any target", I did not build it). |
| PWA under a path prefix | **Not a UI-library question** | Perry already ships `manifest.webmanifest` and `sw.js` and serves relative URLs (`perry:ui/web/web/`, `perry:docs/design-v7.md:151-154`). Any wasm UI can use them. |
| Android | **Missing** | No Android code (grep for `android` in `src/`, `docs/`, `build.zig` finds nothing). A native app would need a new platform package on `none` (like `fabrum-platform-inkview`): surface, input, IME through JNI, clipboard, system keyboard. Zig can cross-compile to Android (guess, needs the NDK libc). Large and risky: the Android IME is the hard part. The PWA stays the practical path. |

For comparison, Perry's GPUI build covers macOS, Windows, Linux (`wayland` and `x11` features, `perry:ui/Cargo.toml:20`) and web (`gpui_web`, WebGPU) from one view crate (`perry:docs/design.md:455`).

## 5. Fit to the Perry UI

Perry UI today: `ui/perry-ui` is 58,000 lines of Rust (views 39,000, model 14,000 with no GPUI, widgets 4,300; about 12,800 lines are tests). Other crates: `terminal` 4,600, `desktop` 840, `web` 1,009 (all counts from `find ... | xargs cat | wc -l`). 76 of 118 work items touch `ui/`.

Legend: **Have** (fabrum has it), **Modest** (buildable on fabrum with modest work), **Large** (large gap).

| Perry need | Perry today | fabrum | Rating |
|---|---|---|---|
| Session list, groups, search, filters | `views/sidebar/` (about 2,600 lines) and `model/mailbox.rs` (1,202). Scroll lists, hover, context menus. | Keyed lists, drawn scroll containers, hover, `search_field`, native popup `menu` service with a drawn fallback (`fabrum:docs/platforms.md:624-628`). Breadth limit 256 per container. | **Modest** |
| Transcript: markdown, code blocks, images, long streaming text | `views/session/transcript.rs` (1,136), `widgets/markdown.rs` (346), `model/markdown*.rs` (1,200). Rich inline runs, GPUI `StyledText`. | One style per text unit. No inline runs, so a paragraph with bold, code and links needs a flow layout that fabrum does not have. Images via `layout.Image` (bitmaps; SVG only in some renderers). No virtualization. | **Large** |
| Text selection and copy across blocks | `widgets/text.rs` (379) with a shared `SelectionModel` across rows (`perry:ui/perry-ui/src/widgets/text.rs:1-30`). | Drawn text: none. Native label: one label only. | **Large** |
| Multi-line prompt editor, IME, paste | `widgets/input.rs` (1,318) on GPUI `EntityInputHandler`, plus `views/session/prompt_box.rs` (623) for chips, slash menu and send keys. | Native `textArea` (NSTextView, GtkTextView, Win32 edit) gives IME, undo, paste and spell check for free. Drawn `textEditor` also exists. Open questions: auto-grow height, key capture (Up, Tab, Enter vs Shift+Enter) inside a native view, a popover anchored to the caret. | **Modest** (guess: needs a spike) |
| Terminal panel (libghostty-vt grid, keys, resize) | `ui/terminal` (4,600; view 1,576, box drawing 695, key bar 469). | Ghostty is Zig, so the model links directly (no `libghostty-vt-sys` wrapper). Drawing needs either many boxes and texts (heavy for an 80 x 24 grid with the unit limits) or a new `Content` type that every renderer must learn. Keys: drawn elements get declared keys and `textInput`. | **Large** (but a good Zig fit) |
| Settings forms | `views/settings/` (about 9,000 lines), `schema_form` widget and model (3,100). | Native checkbox, toggle, slider, stepper, text field, dropdown, radio group. Forms guide exists. Dynamic JSON-schema forms must be rebuilt. | **Have**, with a rebuild of the logic |
| Menus, dialogs, popovers | `dialogs.rs`, `modal.rs`, `context_menu.rs`, `popover.rs`, model picker. | Native menu bar, native alerts, file choosers, popup menus, drawn fallbacks, floating units for popovers (`fabrum:docs/layout.md:242-262`). | **Have** (popover polish: Modest) |
| Touch and on-screen keyboard on phones | Works in the web build after fixes (WI-055, WI-098, WI-099). Mirror `<textarea>` for IME in `gpui_web`. | `Capabilities.pointer = .touch`, touch pan for drawn scroll, long press (`fabrum:docs/app.md:552-560`, `:626`). `Capabilities.keyboard = .on_screen`, but text entry on a device with an on-screen keyboard goes through a modal `ctx.systemText` request (`fabrum:docs/app.md:677-680`, `fabrum:src/app/message.zig:447`), not inline editing. | **Large** for phones (needs a web or Android text bridge) |
| Keyboard shortcuts | `mod+n`, `mod+,`, `Escape` and others with GPUI key contexts. | `ui.shortcut` with a platform-aware `shortcut` modifier, menu key equivalents, `Keymap` per OS (`fabrum:docs/app.md:602-617`). | **Have** |
| Theming, light and dark | Own tokens (`theme.rs`), `ThemeChoice` Light, Dark, System, terminal palette from theme. | `native.Theme` follows the platform. Per-window `dark` option on AppKit, GTK and Win32 (`fabrum:src/app/platform/appkit.zig:41`). Native controls cannot take Perry's own color tokens. Perry would choose between native look and its own look (drawn widgets everywhere). | **Modest**, and a design decision |
| Scroll performance, large content | GPUI scroll. The session view scrolls rows (guess: Perry does not use a GPUI virtual list in `transcript.rs`; I did not confirm). | Native scroll views on AppKit and Win32 (a 2-million-point document test exists, `fabrum:docs/platforms.md:357`). Drawn scroll containers clamp and pan. No virtualization. My benchmark: 7.2 ms per frame for 2,000 rows (headless). | **Large** until a virtual list exists |
| Accessibility | None on the web (no tree, `perry:docs/design.md:456`). GPUI desktop has partial support (guess, not checked). | Native controls are accessible for free. Drawn content has none yet: it is a design note (`fabrum:docs/hybrid-design.md:775-777`). | **Modest** gain on desktop for forms; **Large** gap for drawn transcript and terminal |
| Images, attachments, file chooser | `session/attachments.rs` (824). | Native file chooser service. `layout.Image` for decoded bitmaps. Clipboard images and drag and drop: not found (guess: missing). | **Modest** |
| Fonts and CJK | Bundles Lilex and IBM Plex. Web needs the `EmojiAndCjk` canvas fallback. | Native: system fonts and shaping (CoreText, Pango, DirectWrite). Web: could use the browser through a `measureText` import. | **Have** natively; **Modest** on web |
| Tests | GPUI `TestAppContext`, about 12,800 test lines. | `app.testing.Harness` with a fake native tree. A different style, but good. | **Modest** (rewrite) |

## 6. Integration with the Rust code

What crosses the boundary today: `perry-ui` links `perry-client-core` (9,881 lines) and `perry-protocol` (3,797 lines) as Rust crates. `ClientStore` has a large async API (about 100 public methods in `store.rs`), `Change` events and serde types (`perry:crates/perry-client-core/src/lib.rs:1-71`, `perry:ui/perry-ui/src/views/store_model.rs:1-90`). `client-core` uses tokio, tokio-tungstenite, rusqlite, keyring and reqwest natively. On wasm it uses `fetch` and the browser WebSocket (`perry:crates/perry-client-core/Cargo.toml`).

### Option A: keep `client-core` in Rust behind a C ABI (recommended if Perry adopts fabrum)

- Add a crate `perry-client-ffi` (`staticlib`). It owns a tokio runtime and a `ClientStore`. The C ABI is small and message based:
  - `perry_client_new(config_json) -> handle`
  - `perry_client_command(handle, json) -> request_id` (async)
  - `perry_client_set_callback(handle, fn(event_json, user))`
  - `perry_client_snapshot(handle, query_json) -> buffer`
  - `perry_buffer_free(buffer)`
- The callback runs on a Rust thread. The Zig side calls `Runtime.poster().post(...)` there. This is the thread-safe entry that fabrum already has (`fabrum:docs/platforms.md:521-523`).
- Zig gets types from generated code. Make the JSON schema from `perry-protocol` (for example with `schemars`) and generate Zig structs (guess: 2 to 3 work items). Without it the two sides drift.
- The shared 14,000-line `model/` (grouping, sorting, find, schema form logic, markdown parse) has no GPUI. It could also move behind the ABI as Rust, so the Zig UI stays a thin view layer. That keeps the tested logic and cuts the port cost a lot. Cost: every list crosses the boundary as JSON or a binary format (guess: fine for session lists, needs care for large transcripts; send diffs).
- The UI workspace pin (Rust 1.100.0 for Zed) would go away. The FFI crate can live in the root workspace on stable Rust (`perry:AGENTS.md` rule about `ui/` would change).
- The terminal: Ghostty is Zig, so the Zig UI would import its Zig module directly and drop `libghostty-vt-sys` and the C API. This is a real simplification, and Perry's build already needs Zig 0.17 (`perry:ui/README.md`, "Terminal").

### Option B: port `client-core` to Zig (not recommended)

- It means a Zig HTTP and WebSocket client with TLS (std has a TLS client; guess: usable), SQLite (link the C library), a keychain layer for three OSes, PKCE and the sign-in flow, the pi event decoder (the `pi-codes` crate), the reconnect actor and 2,000 lines of store logic. About 13,000 lines of Rust to port, and the server, runner and executor stay in Rust and share `perry-protocol`.
- Every protocol change would then need two edits in two languages. This is the main reason to reject it.

### Option C: JS does the network on the web, Rust does state only (not recommended)

- It splits `client-core` in two for one target. Large refactor with little gain.

### The wasm build

- **Two modules** (recommended): the Zig UI wasm (155 KB for the core in my probe, more with a renderer and widgets) and the Rust `client-core` wasm (`wasm-bindgen`, `fetch`, WebSocket). A small JS bridge copies JSON strings through linear memory and calls `poster()` in the UI module. Both stay single-threaded. Guess: adds about 1 to 2 MB raw for the Rust part (not measured).
- **One module** (not recommended): link a Rust `wasm32-unknown-unknown` staticlib into the Zig wasm. Rust web code needs `wasm-bindgen` glue and JS imports. Combining them with `wasm-ld` is fragile (guess).

## 7. Migration path

- **Not a view-by-view migration inside one window.** GPUI owns the window and the loop on each platform. fabrum owns its host view and the loop (`fabrum:docs/hybrid-design.md:60-70`). I know of no way to embed one in the other (guess; I did not try). A second executable for one view is possible but not useful.
- **Per platform is possible**, if both UIs share the same boundary. The GPUI app can keep calling `client-core` as a Rust crate while the new Zig app calls it through the C ABI. Order of platforms: macOS first (AppKit is the best-supported fabrum platform), then Linux (GTK, after real validation), then Windows, and the web last (the platform does not exist yet).
- **Cost of the transition:** two UIs for a long time. Each feature then has two implementations, unless the logic stays in Rust behind the ABI (Option A with a shared `model/`).
- **Design change to accept first:** native look. Native controls will not match Perry's own tokens and layout sizes (sidebar 256 px, column 736 px, `perry:docs/design-v2.md` 9.5). The user said this is the point of fabrum. Perry's web and phone views would still need drawn widgets or DOM-backed controls.

### Rough effort (guess, in work items of the size in `docs/work/`)

| Part | Work items |
|---|---|
| fabrum prerequisites (section 8, done in the fabrum repo) | 25 to 35 |
| `perry-client-ffi` crate, schema to Zig codegen, build integration, CI | 5 to 7 |
| Port of the model and logic that stays in Zig (if not kept in Rust) | 0 to 10 |
| Shell, sidebar, router, dialogs | 5 |
| Session view: transcript, prompt box, attachments, find, fork | 8 |
| Right panel: files, diff, file view, delegates, chat | 5 |
| Terminal panel | 3 |
| Settings (about 9,000 lines of Rust today) | 8 |
| Draft, pickers, popovers, local settings | 4 |
| Web build and PWA integration, phone layout and tests | 6 |
| Packaging for three OSes, CI, release workflow changes | 4 |
| **Total** | **about 70 to 90** |

Perry's own UI history is a useful scale: 76 of 118 work items touched `ui/`.

## 8. Risks and benefits compared with GPUI

| Topic | GPUI (today) | fabrum |
|---|---|---|
| Binary size | Desktop release 6.3 MB. Web 7.3 MB raw, 2.0 MB Brotli (`perry:docs/design.md:456`, WI-008). Fonts are bundled. | AppKit counter 554 KB (measured, system frameworks are not counted). wasm core 155 KB (measured, no renderer, no fonts). The final size will grow. Large benefit. |
| Startup time | Not measured here. | Not measured. Native widgets are cheap to create (guess). |
| Native look and feel | Custom drawn look on all platforms. | Native controls on macOS, GTK and Win32. A main benefit, but it breaks pixel parity between platforms. |
| IME | Own `EntityInputHandler` plus a web mirror textarea (618 lines in `gpui_web/src/ime_mirror.rs`). Works on the web in Chrome; real IME checks are still open (`perry:docs/design.md:459`). | Native text controls give full IME for free on macOS, GTK and Win32. Drawn editor has `preedit`. Web: not built. |
| Accessibility | None on the web. | Free for native controls. None for drawn content. No web tree yet. |
| Web build | Exists. `gpui_web` is vendored and patched (`perry:ui/Cargo.toml:29-30`, WI-055). WebGPU only. | Missing. The `none` platform proves the core runs on wasm. A new host is needed (guess: 3,000 to 4,000 lines, from the size of the GTK and AppKit platforms at about 3,200 and 3,800 lines). |
| Dependency on upstream | A pinned Zed revision, Rust 1.100.0, and a vendored patch of `gpui_web`. Upstream web support is young. | No upstream. Zig 0.17 is pre-1.0 and changes each release (the `std.Io` rewrite is in 0.17). Perry already depends on Zig 0.17 through `libghostty-vt`. |
| Maintenance | A large upstream team writes GPUI, but Perry patches it. | One author. Bus factor 1. No CI. Many "initial" and "unverified" notes. This is the largest risk. |
| Rich text, selection, virtual list | GPUI `StyledText` has runs. Perry wrote its own selectable text. | Missing. |
| Performance headroom | Retained element tree, GPU painting. | Immediate mode with a whole-screen `view` each frame. 7 ms for 2,000 rows (headless). Damage tracking is good. Needs windowing for long lists. |
| Language and tooling | Rust everywhere. One toolchain. | Zig for the UI and Rust for the rest. Two toolchains, an FFI schema and two test styles. The user accepts this. |
| Build complexity | `libghostty-vt-sys` already builds a Zig library inside `cargo`. | A Zig build that links a Rust staticlib (or a Cargo build that runs Zig). The cross-build matrix (Linux GTK libraries, Windows SDK) is new. |

## 9. Recommendation: adopt later

**Do not adopt now. Do not start a partial migration.** Keep GPUI. Re-evaluate when the milestones below are done. The decision does not need a hurry: the current GPUI UI works, and the work item list has no GPUI blocker (guess: I did not check open follow-ups).

fabrum features that must exist first:

1. **A web platform.** Either a browser host on the `none` platform with a Canvas2D renderer and a `measureText` import, or a real `.web` platform with DOM controls (`<input>`, `<textarea>`, `<button>`). The DOM option fits the "native variant" idea best and gives IME, the on-screen keyboard, selection and an accessibility tree for free. It must work as a PWA under a path prefix and in Safari, Firefox and Chrome on Android.
2. **Rich, selectable text.** Inline runs (bold, italic, code, link) in one wrapped paragraph. Hit testing, selection across blocks and rows, and copy. Needed for the transcript.
3. **A virtual list.** Variable row height, stick to bottom, no hard breadth limit of 256, and a documented cost for 10,000 rows with streaming at 30 Hz. My benchmark is a starting point (7 ms at 2,000 rows).
4. **Linux validated.** GTK 4 on real X11 and Wayland machines, with IME, HiDPI and AT-SPI. A CI job for Linux, macOS and Windows.
5. **Win32 beyond "initial".** Real IME, cross-monitor DPI, and parity of the widget set with AppKit and GTK.
6. **A canvas or grid content API** that every renderer supports, so a terminal grid (or a ready terminal widget on libghostty) can be drawn without one box per cell.
7. **Inline text entry on touch devices** (not only the modal `systemText`), with safe-area and keyboard-resize handling, and a decision about Android.
8. **Accessibility for drawn content** on the three desktop platforms and the web.
9. **API stability and a second maintainer or a funded commitment.** At least a tagged `0.x` with a change log, CI, and an up-to-date README.

Use fabrum **in Perry for a part only?** Not now, for the embedding reason in section 7. A good small experiment that does not touch Perry: a Zig prototype that connects to the fixture server (`perry-fixture`) through the C ABI of a `perry-client-ffi` spike, with a session list and a read-only transcript on macOS. It would test items 2 and 3 and the FFI shape for about 4 to 6 work items (guess) before any commitment.

## 10. Open questions for the user

1. Is native look on desktop worth losing pixel parity with the web and phone clients? Perry's design has its own tokens (`perry:docs/design-v2.md` 9.5).
2. Is the web (wasm and PWA) a hard requirement for Perry? fabrum has no web platform. If a future Perry client may drop the wasm UI, the weighing changes.
3. Do you want to build the web platform for fabrum as DOM-backed controls or as a canvas host? DOM fits the native-variant idea. Canvas is closer to the current GPUI web build.
4. Where should the shared view logic live: Rust (kept in `perry-ui/model`, behind the ABI) or Zig? This decides most of the port size.
5. How much time do you want to give fabrum itself? About 25 to 35 items of fabrum work come before any Perry work.
6. Should the transcript use native text views (NSTextView and GtkTextView with attributed strings) for rich text and selection, instead of drawn text? It gives selection and IME for free but is hard to virtualize and hard to match on the web.
7. Is a native Android app a goal, or does the PWA stay the Android client?
8. Do you accept a second UI for a long time (GPUI web and Zig desktop in parallel) during the transition?

## 11. Evidence notes and limits

- I did not run GTK, Win32 or any GUI example. I did not measure startup time, memory or real-font frame time.
- Claims about Perry's transcript list (virtual or not) are a guess. I found no `ListState`, `uniform_list` or `gpui::list` in `ui/perry-ui/src`, but the file has one `overflow_y_scroll` at `views/session/transcript.rs:991`; the main scroll may live in another file.
- The probe and benchmark programs live in the session scratch directory, not in either repository. Their core is small: a root component with `ui.open`, `ui.print` and `widgets.button`, run with `app.Runtime(.{})`, and `rt.frame(...)` plus `rt.damage()`. Rebuild them from `fabrum:examples/headless.zig` with a `std_options.logFn` that does nothing for wasm.

## 11. Decisions of the user (2026-12-01)

1. A native look on desktop is worth the loss of pixel parity with the web and phone clients.
2. The web client (wasm and PWA) is a hard requirement.
3. fabrum on the web uses DOM-backed controls.
4. The client goes all Zig. The client logic (`client-core`) moves to Zig, so there is no FFI in the client. The server, the workspace runner and the executor stay in Rust, unless a specific need appears.
5. Spend as much time on fabrum as necessary.
6. Native Android and iOS apps are a stretch goal. The PWA is the phone client for now.

Plan:

- A separate orchestrator thread in the fabrum repository implements the fabrum features of section 9 first.
- The Perry migration starts after the self-hosting work items (WI-111 to WI-117, `docs/design-v8.md`).
