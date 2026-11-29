# Mobile clicks: root cause

## Summary

Touch events are not the cause. Taps reach GPUI, and they work at 390 px when the emulated device pixel ratio (DPR) is the same as the DPR of the real screen. The bug is a scale mismatch in `gpui_web`. It occurs when the emulated DPR is not the same as the DPR of the host screen. This is the case for the Chrome DevTools device presets (iPhone: DPR 3) on this Mac, which has DPR 1 screens.

- Chrome reports `ResizeObserverEntry.devicePixelContentBoxSize` from the real screen. It does not apply the emulated DPR. At an emulated DPR of 3, it gives 390x844, not 1170x2532.
- `window.devicePixelRatio` gives the emulated value, 3.
- `gpui_web` calculates logical size = physical size / DPR = 390 / 3 = 130 px. It sets `scale_factor = 3`. GPUI then does the layout for a 130x281 window and draws it 3 times too large into a 390x844 backing store.
- Pointer and touch positions come from `offsetX/offsetY`, in CSS px (0..390). GPUI uses them as logical px. Thus a tap at the visible position of a control goes to a point 3 times farther from the origin. Almost all of these points are outside the 130x281 window, so "clicks do not work at all".

Mouse clicks at the same DPR fail in the same way. At DPR 1 (or any DPR that is the same as the host DPR), taps, mouse clicks, touch scroll and text input all work.

## Evidence (Chrome 158, CDP emulation, 390x844, mobile: true)

ResizeObserver probe on the canvas (`device-pixel-content-box`):

| emulated DPR | devicePixelRatio | devicePixelContentBoxSize | contentRect | canvas.width/height |
|---|---|---|---|---|
| 1 | 1 | 390x844 | 390x844 | 390x844 |
| 2 | 2 | 390x844 | 390x844 | 390x844 |
| 2.625 | 2.625 | 390x844 | 390x844 | 390x844 |
| 3 | 3 | 390x844 | 390x844 | 390x844 |

The host DPR is 1 (two external 1x monitors). On a Retina host (DPR 2) the box would be 780 wide, and an iPhone preset would still have a factor of 1.5 error.

Tests at DPR 3 (screenshots in `scratchpad/webcheck/`):

- Tap at (90,78): this is where the sidebar button shows. Result: no change (`d3-1-visible-button.png`).
- Tap at (30,26): this is one third of that position, and it shows empty space. Result: the drawer opens (`d3-2-third-coords.png`).
- Mouse clicks at the same two points give the same results (`d3m-1.png`, `d3m-2.png`).
- With a page shim that forces `devicePixelRatio = 1` before the wasm starts, the layout is correct at emulated DPR 3. A tap on the visible button opens the drawer (`shim-1.png`). This confirms the cause.

Tests at DPR 1 with touch emulation (`touch.cjs touch ...`):

- The event order for a tap: `pointerdown(touch)`, `touchstart`, `gotpointercapture`, `pointerup(touch)`, `lostpointercapture`, `touchend`. No `pointercancel`, also for a swipe.
- A tap opens the drawer, opens a session from the drawer, and closes the panel sheet.
- A vertical swipe in the drawer list scrolls it (the list moved 8 px to its end).
- A tap on the composer focuses the IME mirror `<textarea>` with `inputMode = "text"` (keyboard allowed). `Input.insertText` puts the text in the composer.

## Answers to the questions

- DOM events that `gpui_web` uses on the canvas: `pointerdown`, `pointerup`, `pointercancel`, `pointermove`, `pointerleave`, `pointerenter`, `wheel` (not passive), `touchend` (not passive, only to call `preventDefault`), `contextmenu`, `dragover`, `drop`. Keyboard and IME events go to a hidden `<textarea>` (the IME mirror). It does not use `mouse*` events on the canvas. The document gets `mousemove`/`mouseenter` (`platform.rs:815-816`).
  `~/.cargo/git/checkouts/zed-a70e2ad075855582/11e4141/crates/gpui_web/src/events.rs:148-171, 237-321, 323-388, 449-484, 570-620`.
- Touch path: `pointerType == "touch"` gives `PlatformInput::Touch`. The GPUI gesture recognizer (`crates/gpui/src/gestures.rs`) changes a tap into a synthetic `MouseDown`/`MouseUp`, so `on_click` works. A pan gives `ScrollEvent`s.
- `touch-action`: `none` on the canvas twice. It is in `ui/web/web/index.html:9` and in `gpui_web/src/window.rs:126`. This is correct.
- `pointercancel`: it does not fire for a tap or a swipe.
- Invisible overlay: no. The only other elements with `pointer-events: auto` are `#status` (hidden after start) and the 7x7 px IME `<textarea>` at (0,0). `elementFromPoint` gives `CANVAS`. A closed drawer is not in the element tree (`shell.rs:1104`, `.when(narrow && self.sidebar_open ...)`).
- Mouse at 390 px compared to touch: the two act the same. Both work at DPR 1, and both fail at DPR 3.

## Root cause in code

`gpui_web` at the pinned Zed rev `11e4141`. It is not patched. It comes from `ui/web/Cargo.toml` (the `gpui_web` git dependency).

- `crates/gpui_web/src/window.rs:289-306`: `dpr = devicePixelRatio`, physical size = `devicePixelContentBoxSize`, logical = physical / dpr. The calculation trusts that the physical box and `devicePixelRatio` agree.
- `crates/gpui_web/src/window.rs:361-368`: it sets `bounds.size = logical` and `scale_factor = dpr`.
- `crates/gpui_web/src/events.rs:1478-1481`: pointer positions are `offsetX/offsetY`, in CSS px. This is correct only if logical px = CSS px.

On a real phone the two values agree. (Android Chrome reports a correct box. iOS Safari has no `devicePixelContentBoxSize` and uses the `contentRect * dpr` fallback.) Thus a real device probably does not have this bug. But the code does not check that the two values agree. It always fails in Chrome DevTools device mode when the preset DPR is not the same as the screen DPR.

## Fix proposal

Make the logical size always come from the CSS box, and calculate the scale from the two boxes. Then the logical px are the same as CSS px, and the pointer positions are correct.

In `gpui_web/src/window.rs`, in `create_resize_observer_closure`, for the `has_device_pixel_support` branch:

```rust
let rect = entry.content_rect();               // CSS px
let lw = rect.width() as f32;
let lh = rect.height() as f32;
let size: web_sys::ResizeObserverSize = entry.device_pixel_content_box_size().get(0).unchecked_into();
let pw = size.inline_size() as u32;
let ph = size.block_size() as u32;
// Use the real ratio of backing pixels to CSS pixels, not window.devicePixelRatio.
let scale = if lw > 0. { pw as f32 / lw } else { dpr as f32 };
// then: s.bounds.size = (lw, lh); s.scale_factor = scale; callback(new_size, scale)
```

Also use the same ratio in the clamp branch (`clamped / scale`). Keep `dpr` only for the media query that detects DPR changes.

How to ship it in Perry:

1. Preferred: vendor `gpui_web` (or fork Zed at `11e4141`) with this change, and point to it with a `[patch."https://github.com/zed-industries/zed"]` entry in `ui/Cargo.toml`. Send the same fix to Zed upstream.
2. Short-term workaround, with no Zed change: in `ui/web/web/index.html`, before `mod.default(...)`, measure the canvas or a probe element with a `device-pixel-content-box` ResizeObserver. If `box.inlineSize / contentRect.width` is not `devicePixelRatio`, redefine `window.devicePixelRatio` with a getter that returns the measured ratio. The test shim (getter that returns 1) proved that this works at emulated DPR 3. It is a hack, because the ratio must be measured again after a zoom.

A test for the fix: a CDP run with `setDeviceMetricsOverride({width:390,height:844,deviceScaleFactor:3,mobile:true})`. A tap at the visible position of the sidebar button must open the drawer.

## Other mobile problems that I saw

1. Panel sheet covers the session (layout). At a width below the full-screen limit, the panel is a full-screen sheet (`perry-ui/src/model/panel.rs:59-67`, `shell.rs:1079-1100`). The open state of the panel is kept across sessions. Thus when you open a session on a phone, you can see only "Press + to open Files or a terminal." with `+` and `x`. The transcript is behind it. A phone should probably start with the panel closed, or the open state on a narrow window should not be kept.
2. Top bar at 390 px: the status row wraps into two lines ("status: idle  $0.0000 ..." and "Live  Connected", with "Rename" and "Archive" on the right). This uses vertical space, but it is usable.
3. `index.html:5` has `height=device-height` and `user-scalable=0`. `height=device-height` is not a standard property and has no effect. `user-scalable=0` blocks pinch-zoom (an accessibility problem). `gpui_web` reads `interactive-widget` from this meta tag (`events.rs:409-425`). Think about adding `interactive-widget=resizes-content` (or `overlays-content`) to control how the on-screen keyboard changes the viewport.
4. Touch scroll and text input work in emulation. I could not test a real on-screen keyboard, iOS Safari, or the keyboard dismissal logic, because emulation has no software keyboard.
5. The drawer has no visible close button. You close it with a tap on the scrim or on the sidebar toggle. I did not test the scrim tap.

## Tools

- `scratchpad/webcheck/touch.cjs`: modes `touch | mouse390 | desktop`. Env `DPR` sets the emulated DPR. Steps: `reload`, `tap:x,y`, `cdptap:x,y`, `swipe:x,y1,y2`, `click:x,y`, `insert:text`, `eval:js`, `log` (DOM pointer/touch event log), `shot:name` (full-resolution CDP screenshot).
- `scratchpad/webcheck/touch-shim.cjs`: the same, plus `SHIM=1` forces `devicePixelRatio = 1`.
- `scratchpad/webcheck/ro.js`: the ResizeObserver probe.

No repo files were changed. The composer draft text that I typed was deleted again.
