# WI-029: Web polish from the WI-017 follow-ups

- Status: in-progress
- Wave: 7
- Depends on: WI-017
- Path: `ui/perry-ui` (tree arrows), `ui/web` (build script), `crates/perry-server` (static files, auth tests), `scripts/`
- Branch: ssttevee/web-polish

## Goal

Close the open follow-ups of WI-017.

## Scope

- Tree arrows: `▸` and `▾` show as a missing-glyph box on the web, because the bundled fonts lack them. Draw the arrows (a small GPUI shape or a glyph that the bundled fonts have), on desktop and web the same way.
- Cache: make `ui/web/build-web.sh` write content-hashed file names for the JS glue, the wasm and other assets (keep `index.html` as is). The server sends `Cache-Control: public, max-age=31536000, immutable` for hashed names and keeps `no-cache` for `index.html` and unhashed files. Keep the precompressed `.br`/`.gz` support.
- Redirect loop: prove with a test that a browser that does not keep cookies cannot loop between `/` and the login (the binder cookie check at the callback should stop it with a 400). If the test shows a loop, add a guard.
- Range requests: add tests for the static file handler.
- IME first-key bug on the web (`nihongo` gives `n日本語`): investigate for at most a short time. Find whether the cause is in `gpui_web` (Zed pin) or in the Perry input widget. Fix it only if the fix is in Perry code and small. Else record the cause and a link to the upstream code.
- A local check script `scripts/check-all.sh`: fmt, clippy and tests for the root and `ui/`, the wasm check, and with `--docker` the server and runner image builds. There is no CI; this is the replacement.

## Acceptance criteria

- Tests for the cache headers (hashed and unhashed), the loop guard and ranges.
- The web build still works (`ui/web/build-web.sh release`) and `index.html` refers to the hashed names.
- Root and `ui/` pass fmt, clippy and tests. `scripts/check-all.sh` runs.

## Log

## Follow-ups
