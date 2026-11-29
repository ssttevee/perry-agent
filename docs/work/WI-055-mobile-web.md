# WI-055: Mobile web: scale fix and phone layout

- Status: todo
- Wave: 15
- Depends on: —
- Path: `ui/vendor/gpui_web` (new), `ui/Cargo.toml`, `ui/web`, `ui/perry-ui`
- Branch: —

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

## Follow-ups
