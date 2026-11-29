# WI-029: Web polish from the WI-017 follow-ups

- Status: done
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

Plan (design agent, codex/gpt-6.1-terra, high). I kept it as given:

1. Tree arrows: replace the text marks with a small GPUI path (a filled triangle). The bundled fonts are IBM Plex Sans and Lilex, and none has `▸` or `▾`.
2. Hashed names: `build-web.sh` hashes the final wasm and the glue and puts the names into `index.html`. The server finds a hashed name by the pattern `<name>.<12 lowercase hex>.<ext>`. Only a success or a 304 gets `immutable`.
3. Loop test with the mock OIDC provider. Add a guard only if the test fails.
4. Range tests for the static handler.
5. IME: the likely cause is in the Zed `gpui_web` key down code. Do not add a Perry heuristic.
6. `scripts/check-all.sh` with `--docker`.

What I did:

- `ui/perry-ui`: new `widgets/chevron.rs` draws a filled triangle with `canvas` and `PathBuilder`. A closed mark points right, an open mark points down. The tree rows (`views/app.rs`) and the tool call rows (`views/session.rs`) use it, so desktop and web look the same. One unit test.
- `ui/web/build-web.sh`: the wasm and the glue get names like `perry_web_bg.<hash>.wasm` and `perry_web.<hash>.js`. `ui/web/web/index.html` has two placeholders that the script replaces, and the script fails if one stays. `index.html` keeps its name. The old `?v=` query is gone. The glue has no reference to the wasm name, because `index.html` passes `module_or_path`. `docker/server/Dockerfile` copies the whole `dist` directory, so it needs no change.
- `crates/perry-server/src/web.rs`: `is_hashed_name` and `mark_with`. A hashed file with a 2xx or 304 answer gets `Cache-Control: public, max-age=31536000, immutable`, also for a `.br` sibling and for a range answer. A 404, a 416, `index.html`, the HTML fall back and unhashed files keep `no-cache`. `docs/design.md` (section 13.3) and the module doc describe the new rule.
- Tests in `web.rs`: the name pattern (good and bad names), the cache headers (hashed, 304, `.br`, bad hash, plain name, missing hashed name, index, fall back), and ranges (closed, open and suffix ranges, a plain file, 416 with `Content-Range: bytes */10`, `HEAD` with a range).
- Test in `auth/tests.rs`: `a_browser_without_cookies_cannot_loop_between_the_page_and_the_login`. The page goes to the login, the provider goes back to the callback with no cookie, and the answer is a 400 with no `Location` and no session. The state is used up, so a repeat also gets a 400. A binder cookie of another login does not help. **No loop guard is needed**: the binder check at the callback already stops it.
- `scripts/check-all.sh`: root and `ui/` fmt, clippy and tests, the wasm check, and with `--docker` the images of `docker/server` and `docker/runner`. It rejects unknown arguments. `PERRY_GIT_WORKAROUND=1` sets the git environment for cargo.

IME first-key bug (`nihongo` gives `n日本語`): the cause is in `gpui_web`, not in Perry. I found it by reading the code. I did not trace the browser events.

- `crates/gpui_web/src/events.rs`, `register_key_down` (Zed rev 11e4141): https://github.com/zed-industries/zed/blob/11e4141daab052916566e2f617f128b15b5b7d1c/crates/gpui_web/src/events.rs#L712
- On macOS, Safari and Chrome send the first `keydown` of a composition before `compositionstart`. For that event `is_composing` is false. The handler then calls `replace_text_in_range` with `key_char` (`n`) and calls `prevent_default()`. The browser IME never sees the key, so it starts the composition with `ihongo`. The result is `n` plus the converted text.
- Perry's `widgets/input.rs` only receives `replace_text_in_range` and cannot know that `n` is the start of a composition. A Perry-side fix would need to delete text that may be real, so I did not add one.
- Likely upstream fix: in `register_key_down`, do not insert text when the event has `key_code() == 229` (the IME "process" code) or the key is `Process`, and let the browser deliver the text through the composition events. This is not tested.

Review (codex/gpt-6.1-terra, high): two findings.

- Medium: no IME record. Fixed in this log.
- Low: the module doc of `web.rs` still said that all files use `no-cache`. Fixed.

Checks (all pass, `PERRY_GIT_WORKAROUND=1 scripts/check-all.sh`): root fmt, clippy and tests; `ui/` fmt, clippy and tests; the wasm check. `ui/web/build-web.sh release` works: `index.html` refers to `perry_web.8f5422359116.js` and `perry_web_bg.0a81a8b6ac0a.wasm` (8.4 MB).

What I did not do:

- I did not build the Docker images (`scripts/check-all.sh --docker` is not run). The web stage uses the same script, and the `COPY` of `dist` is unchanged.
- I did not look at the new arrows in a browser or a desktop window. The wasm check and the build pass, but I did not see the pixels.
- No range test with a `.br` file: the behavior comes from `tower-http`.
- I did not add an `ETag`.

## Follow-ups

- Fix the IME first key in `gpui_web` (see the log): a fork or an upstream patch. Test with a real keyboard, Japanese Romaji, in Safari and Chrome.
- Look at the drawn arrows on desktop and web (size, color, alignment with the label) and run `scripts/check-all.sh --docker` once.
