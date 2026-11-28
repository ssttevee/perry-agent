# WI-008: GPUI web spike

- Status: done (human checks open)
- Wave: 1
- Depends on: WI-001
- Path: `spikes/gpui-web` (a separate Cargo workspace, not a member of the root workspace)
- Branch: ssttevee/gpui-web-spike

## Goal

Decide if GPUI can be the web UI (design section 13.3). Build one small app for desktop and web from the same view code.

## Scope

- Pin one Zed git revision (current main). Record the commit hash. Check if `gpui-kit` (longbridge) works with that revision on wasm, and use it if it does.
- The app: a sidebar list, a scrollable message list with 2,000 messages of mixed length (markdown-like text and code blocks), and a multi-line prompt box. Typing in the prompt box appends a message.
- A fake event stream that adds text deltas to the last message 30 times per second.
- Build for desktop (macOS) and for web (`wasm32-unknown-unknown`, Trunk or the Zed xtask, as `crates/gpui_web/examples/hello_web` does).
- Measure and record: wasm size (raw and after `wasm-opt`, gzip), build steps, toolchain needs (nightly?), and frame smoothness on scroll.
- Test and record: typing, IME (a Japanese or Chinese input method if possible), paste, text selection and copy, scroll with mouse and trackpad, window resize. Record which browsers you tested (Chrome, Safari, Firefox).
- Write `spikes/gpui-web/REPORT.md` with the results and a clear go or no-go recommendation, plus the risks.

## Out of scope

- Perry API calls.

## Acceptance criteria

- Both builds run.
- `REPORT.md` exists with measurements, the test table, and the recommendation.
- Items that need a human check (for example iOS Safari) are listed in the report.

## Log

Plan decisions (from a plan review by the planner model, with my own changes):

- Use one pinned Zed git revision first. Test gpui-kit as a separate probe, because gpui-kit uses the `gpui-pre` crates, not the Zed `gpui` package.
- Build the web target on stable Rust with threads off (`default-features = false` on `gpui_platform` and `gpui_web`). Test nightly only if stable fails. It did not fail.
- Skip Trunk. Use `cargo build` + `wasm-bindgen` + a static page. This gives full control and the old local Trunk is too old.
- Share code in one crate: a library with all views and `run()`, a thin desktop `main`, and a `wasm_bindgen(start)` entry.
- Measure with a visible Chrome window driven by `puppeteer-core` (installed under `spikes/gpui-web/tools`). The T3 preview tab throttles `requestAnimationFrame`, so I did not use it for timing.

Done:

- Pinned Zed revision `11e4141daab052916566e2f617f128b15b5b7d1c`, Rust 1.100.0, `wasm-bindgen` 0.2.129.
- Built the spike app in `spikes/gpui-web` (sidebar, 2,000-message virtual list, multi-line prompt box, 30 Hz fake stream). Both targets build and run. Web size: 7.33 MB raw, 2.85 MB gzip, 2.04 MB Brotli. Desktop release: 6.3 MB.
- Frame timing in Chrome: `requestAnimationFrame` intervals median 10 ms, max 12 ms, none over 20 ms, with scroll and stream. This is not a frame-duration measure.
- Typing, paste, copy, submit, wheel scroll and resize pass in Chrome. IME was tested only with a simulated composition.
- Verified the claims: crates.io `gpui` 0.2.2 fails for wasm32; the published `gpui-kit` 0.11.0 needs nightly (`wasm_thread`); `gpui-kit` from git builds on stable. No accessibility tree. Fonts must be bundled (CJK needs the canvas fallback). The "16-24 MB" size is true only without size optimisation.
- Result and recommendation: conditional GO (see `spikes/gpui-web/REPORT.md`).

Not done:

- No real IME test, no Safari, Firefox, iOS or Android test, no trackpad test, no physical Retina test. No one looked at the desktop window (no screen capture permission).
- gpui-kit was only compiled, not run. No matched size comparison.

Tools I installed: `wasm-bindgen-cli` 0.2.129 (this replaced the older 0.2.83 in `~/.cargo/bin`), `wasm-opt` 133 with `cargo install`, Rust 1.100.0 (rustup auto-installed it), `wasm-bindgen-cli` 0.2.130 under the session scratch directory (probe only), `puppeteer-core` under `spikes/gpui-web/tools/node_modules` (ignored by git).

Code review (second model, high effort). Fixed: wrong selection and IME rectangles for ranges over several rows; frame timing claim wording; size, kit, DPR and desktop claims; the build script no longer changes the git config by default. Declined or deferred: wheel scroll and drag auto-scroll in the prompt box; a real IME Enter test; a browser performance trace; a matched kit size build.

Commit scope note: the spike commits use the scope `spike`, which is not in the scope list in AGENTS.md. The orchestrator can squash them.

## Follow-ups

- Human checks before WI-017 (list in REPORT.md): real IME, Safari, Firefox, iOS Safari, Android Chrome, trackpad, physical Retina, the desktop window.
- Decide for WI-015: GPUI with our own widgets, or gpui-kit (it uses the `gpui-pre` snapshot, so "one Zed revision" in design section 13.2 does not hold). Update design section 13.2 after the decision.
- Selectable text in the message list (GPUI text is not selectable).
- Prompt box: wheel scroll, drag auto-scroll, test long wrapped text.
- Run the kit probe in a browser. Measure a matched size.
- Record a browser performance trace with real markdown, diff and tool-call content.
- The root `rust-toolchain.toml` uses `stable`. The spike needs Rust 1.100.0 or newer. Check this when the desktop UI joins the root workspace.
