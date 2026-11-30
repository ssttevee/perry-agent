# Perry changes to gpui_web

This directory is the `gpui_web` crate of Zed revision `11e4141daab052916566e2f617f128b15b5b7d1c`.
The `examples/` directory is not copied. Perry uses it through a `[patch]` entry in `ui/Cargo.toml`.
Keep the changes small, so that they can go upstream.

## Changes

1. `Cargo.toml`: replace each `workspace = true` field with an explicit value. The values are the
   ones in the root `Cargo.toml` of Zed at the same revision. Set `publish = false` and
   `edition = "2024"`. Remove the `[lints]` table. `ui/Cargo.lock` keeps the same versions.
2. `src/window.rs`, `create_resize_observer_closure`: the logical size comes from
   `entry.content_rect()` (CSS px). The scale is `devicePixelContentBoxSize.inline_size`
   divided by the CSS width. It is not `window.devicePixelRatio`.
   - Reason: Chrome device mode reports the device pixel box of the host screen, but
     `devicePixelRatio` of the emulated device. The old code then made a window that was too
     small, and pointer positions (CSS px) did not match.
   - The same scale is used in the zero-size path, in the texture clamp path and in the
     callback. An empty device pixel box falls back to `devicePixelRatio`.
3. `src/window.rs`: the early return check also compares the CSS size
   (`WebWindowInner::last_css_size`), so that a change of CSS size with the same backing size
   still gives a resize.
4. `src/events.rs`, `register_drop`: a drop of files (any type, `dataTransfer.files`) reads the blobs
   and gives the focused input handler a `InputHandler::paste` with one `ClipboardEntry::ExternalPaths`
   entry. The paths are the file names only (the web has no paths). The names and the bytes go
   into a queue that the app reads with `take_dropped_files()`. A file over `MAX_DROPPED_BYTES`
   (32 MiB) is not read: its queue entry has an error text. A drop with no focused input does
   nothing apart from the queue.
   - `Cargo.toml`: the `web-sys` feature `FileList` is new.
   - Reason: Perry attaches files by drop (WI-062, WI-075), with the real file name. GPUI has no
     web type for a dropped `File`, and `ExternalPaths` needs file system paths.
5. `src/events.rs`, software keyboard delete and refocus (WI-069). Two changes, both new
   helper functions, with small edits at the call sites:
   - Backspace and Delete. When the hidden mirror has no text, the browser has nothing to delete and
     sends no `input` event, so an app with no text (a terminal) lost the key. `register_key_down`
     no longer returns early for `backspace` and `delete` in this case, and `register_before_input`
     maps `deleteContentBackward`, `deleteWordBackward` and the forward types to a synthetic
     keystroke (`deletion_keystroke`: backspace, Ctrl-W, delete).
   - Reopen. `show_virtual_keyboard` also refocuses the mirror (`keyboard_may_be_closed`) when the
     mirror has no text and the page gives no proof that the keyboard is open
     (`keyboard_height >= 1`). A closed keyboard keeps the focus on the mirror, so a tap did nothing.
6. `src/events.rs` and `src/window.rs`, touch hover (WI-099). GPUI draws hover styles from the
   mouse position, and only when the last input was not a touch. A touch does not move the mouse.
   After the `Touch` start event of the first touch, a synthetic `MouseMove` (no button) goes to the
   touch position. This shows the hover and makes the last input a mouse move. A move of the touch
   inside the touch slop sends the `Touch` move event and then the synthetic move again.
   - The hover clears (a `MouseMove` to an off-canvas position, then a `Touch` cancel with an
     unused id that sets the touch modality again) when the touch ends (after the `Touch` end
     event, so that a tap still works), is cancelled, or travels beyond the touch slop (at each move,
     because GPUI sets the mouse position at each scroll step).
   - `TouchHover` holds the owner touch. A second touch does not take the hover.
   - Known limit: the momentum of a fling after a pan sets the mouse position inside GPUI, and
     this backend cannot see it.
