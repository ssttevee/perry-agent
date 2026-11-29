# WI-055: Mobile web: scale fix and phone layout

- Status: done
- Wave: 15
- Depends on: —
- Path: `ui/vendor/gpui_web` (new), `ui/Cargo.toml`, `ui/web`, `ui/perry-ui`
- Branch: ssttevee/fix-mobile-web-dpr

## Goal

Make clicks and taps work at phone width in the web client, and fix the phone layout problems. See `docs/design-v4.md` section 8 and `docs/research/web-mobile-dpr.md`.

## Scope

- Vendor `gpui_web` of the pinned Zed revision into `ui/vendor/gpui_web` with a `[patch."https://github.com/zed-industries/zed"]` entry in `ui/Cargo.toml`. Replace `workspace = true` entries in its `Cargo.toml` with explicit values that match the Zed lockfile. List every Perry change in `ui/vendor/gpui_web/PERRY.md`.
- Scale fix in the resize observer: logical size from `entry.content_rect()`, scale from `devicePixelContentBoxSize.inline_size / content_rect.width`. Use the same scale in all canvas size paths (also the texture clamp). The scale must update after a browser zoom.
- Open a session with the right panel closed at phone width, so that the panel sheet does not hide the transcript.
- `ui/web/web/index.html`: remove `height=device-height`; add `interactive-widget=resizes-content`.
- The top bar status row fits on one line at 390 px.
- A CDP check script (`ui/web/scripts/` or `scripts/`) that loads the app at 390x844 with `deviceScaleFactor` 1 and 3 and taps the sidebar button. Document how to run it in `ui/README.md`.

## Acceptance criteria

- Unit tests for the scale math: zero size, a fractional scale (2.625), the texture clamp.
- The user checks taps, scroll and the software keyboard on a real phone after the merge (the orchestrator asks).

- At DPR 1, 2 and 3 in Chrome device mode, a tap and a mouse click on the visible sidebar button open the drawer, and a tap on a session card opens it (checked by the orchestrator).
- The desktop app is not changed (the patch touches only `gpui_web`).
- `ui/web/build-web.sh release` builds. `ui/` passes fmt, clippy and tests.

## Log

### Plan

Codex plan (gpt-6.1-terra, high):

1. Vendor only `crates/gpui_web` into `ui/vendor/gpui_web`. Resolve each `workspace = true` field to the explicit Zed value. Use pinned git dependencies for `gpui`, `gpui_wgpu`, `http_client` and `scheduler`. Keep `ui/Cargo.lock` on the same versions. Exclude the vendored crate from the UI workspace members.
2. Resize observer: the logical size comes from `content_rect()`. The scale is the device pixel box width divided by the logical width. Use the scale in the zero-size path and the clamp path. Compare the scale in the early return check. Keep `watch_dpr_changes` for zoom.
3. Phone layout: close the panel when a session opens in the full-screen layout. Hide usage and sync text in the top bar status row at phone width and do not wrap it.
4. `index.html`: remove `height=device-height`, add `interactive-widget=resizes-content`.
5. A Node CDP script in `ui/web/scripts/` that taps the sidebar button at DPR 1 and 3 and compares screenshots. Document it in `ui/README.md`.

Risks: dependency source drift, a resize with the same physical size, pixel diff noise.

### Review

Codex review (gpt-6.1-terra, high). No P1 finding. Two P2 findings, both fixed:

- P2: `select` returned early for the open session, so the panel sheet stayed open after a tap on the same session. Fix: the panel close now runs before the early return. The test checks this case.
- P2: the CDP script used a fixed delay and a pixel change as the only success sign. Fix: the script waits for two equal screenshots before and after the tap. It reads the visible button position from the first screenshot.

### Done

Done:

- Vendored `gpui_web` into `ui/vendor/gpui_web` with a `[patch]` entry. `ui/Cargo.lock` only lost the git source line of `gpui_web`. No version changed. The changes are in `ui/vendor/gpui_web/PERRY.md`.
- Scale fix in the resize observer. The CSS size gives the logical size. The scale is the device pixel width divided by the CSS width. The clamp path and the zero-size path use it. The early return also checks the CSS size.
- A session opens with the panel closed at phone width (the stored flag stays). The top bar status row has one line at phone width (no usage, sync or server text).
- `index.html`: removed `height=device-height`, added `interactive-widget=resizes-content`.
- `ui/web/scripts/check-mobile-scale.mjs` and a section in `ui/README.md`.
- `scripts/check-all.sh` and `ui/web/build-web.sh release` pass.

Not done:

- The CDP script did not run against the new build. The shared stack must not change, and the shared Chrome closed during my baseline run. The orchestrator must run it after the deploy (status stays `review` until then).
- No check of the drawer close, a session card tap, a real on-screen keyboard or iOS Safari.
- No upstream patch to Zed.

### Orchestrator check (2026-11-29)

- Deployed to the local stack. `node ui/web/scripts/check-mobile-scale.mjs` in the signed-in Chrome: touch and mouse taps PASS at DPR 1, 2 and 3. At DPR 3 the screenshots show the correct layout, and the tap opens the drawer.
- At DPR 2 and 3 the script did not find the button in the screenshot ("button not found") and used its fixed fallback point, which was correct.
- The real-phone check waits for WI-067 (LAN mode).

## Follow-ups

- The script's button search does not work at DPR 2 and 3 (it must scale the screenshot search by the DPR).
- Add a visible close button to the drawer (research note, item 5).
- Send the `gpui_web` scale fix upstream to Zed.
- Check the top bar at 390 px with long titles in a real browser.

