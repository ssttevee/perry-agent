# WI-008: GPUI web spike

- Status: in-progress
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

## Follow-ups
