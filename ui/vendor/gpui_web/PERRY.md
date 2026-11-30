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
4. `src/events.rs`, `register_drop`: a drop of image files (`dataTransfer.files`) reads the blobs and
   gives them to the focused input handler as `InputHandler::paste` with `ClipboardEntry::Image`
   entries. This is the same path as a pasted image (`register_paste`). Other files and a drop with
   no focused input do nothing. The old code only called `prevent_default`.
   - `Cargo.toml`: the `web-sys` feature `FileList` is new.
   - Reason: Perry adds images to the prompt by drop (WI-062). GPUI has no web type for a dropped
     `File`, and `ExternalPaths` needs file system paths.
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
