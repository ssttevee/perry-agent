# WI-062: Prompt images (UI)

- Status: done
- Wave: 18
- Depends on: WI-061, WI-065
- Path: `ui/perry-ui`, `ui/web`, `ui/desktop`, `ui/fixture`, `crates/perry-client-core` (if needed)
- Branch: `ssttevee/prompt-image-attachments`

## Goal

Let users add images to a prompt and see them in the transcript. See `docs/design-v4.md` section 7.3.

## Scope

- Paste and drop of images into the prompt box, and an attach button (desktop: GPUI path prompt; web: a file input through a host call). First find what `gpui_web` gives for paste and drop of files; write it in the log.
- Chips with a small preview and an "x". A size limit (for example 5 MB for each image, 4 images). Respect `images.blockImages` from the merged settings.
- Send in the existing `images` field of the prompt API (check the format).
- User images in the transcript as small previews; a click opens a larger view.

## Acceptance criteria

- GPUI tests: attach, remove, send (the request has the images); the transcript shows an image row from the fixture.
- A check in Chrome and with a vision model if one exists on `strata` (else only the request).
- `ui/` passes fmt, clippy and tests.

## Log

### Plan (codex gpt-6.1-terra, high, role design)

- Step 1: keep the images in `Message::User` (client core). Step 2: an attachment model with one set of checks for all sources, the chips, the send path and `blockImages`. Step 3: the sources (paste, drop, attach button, host call). Step 4: the transcript row, the large view and the fixture. Step 5: check the request size limits, tests, docs.
- I added the body limit of the prompt route (the plan marked it as a risk): see "Done".

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- P2: `blockImages` was checked only when an image was added. `send_prompt` now checks it again, so a setting that changed later stops the send. The draft stays.
- P2: the transcript decode cache had no bound. It now keeps at most 32 images and decodes again after that.
- P2: the web chooser read all files before the limits. It now checks the count (4) and each size (5 MB) with `File.size` before it reads a file. It rejects the whole selection with the same texts as the other sources.
- P3: the web chooser leaked the closure of the event that did not fire. Both closures and the input now live in the future and drop with it.

Not fixed:

- P2: a web drop goes to the input that has focus when the file reads end, not when the user dropped. If the user changes focus inside that time (milliseconds for a normal image), the image can go to another input or get lost. A fix needs a handler capture in `gpui_web`. Open (see Follow-ups).

### What gpui_web gives for paste and drop (the finding that the item asked for)

- Paste: the DOM `paste` event reads `clipboardData`. Text goes to the focused input handler at once. Image files (`image/*` with a known `ImageFormat`) are read with an async blob read, then `InputHandler::paste(ClipboardItem)` gets `ClipboardEntry::Image` entries. `EntityInputHandler::paste` receives them. No patch was needed. A key binding for paste must not exist on the web (`widgets/input.rs` already has none there).
- Drop: the old code only called `prevent_default` on `dragover` and `drop`. The browser gives `File` objects and no paths, so GPUI has no `FileDrop` for it. I patched `register_drop` (`ui/vendor/gpui_web/src/events.rs`): it reads the image files of `dataTransfer.files` and gives them to the focused input handler as `paste` with image entries. The same path serves paste and drop, so `TextInput` has one event (`PastedImages`). Without a focused input the drop does nothing. The change and the new `web-sys` feature `FileList` are in `ui/vendor/gpui_web/PERRY.md` (item 4).
- File chooser: `prompt_for_paths` returns an error on the web. A new `Host::pick_images` (default `None`) has a web version in `ui/web/src/host.rs`: a hidden `<input type=file>` that opens inside the click. On the desktop the view uses `cx.prompt_for_paths`. A desktop drop (`ExternalPaths`) uses the same path.
- Not checked: the drop patch and the web chooser run only in a browser. They compile (`build-web.sh release`), but no test runs them. See "Check for the orchestrator".

### Done

- Format of the API: `images` in `POST /sessions/{id}/prompt` is `[{mime_type, data}]` with base64 and no `data:` prefix. The server sends `{type:"image", data, mimeType}` to pi. A prompt with images and no text is allowed. `PROTOCOL_VERSION` and `RUNNER_PROTOCOL_VERSION` did not change.
- Server: the prompt route had the axum default body limit of 2 MB. Four images of 5 MB are about 27 MB as base64. The route now has a 32 MB limit (`PROMPT_BODY_LIMIT`). Test: a prompt with 4 MB of image data reaches the runner. The Caddyfile has no limit. The WebSocket limit of 1 MB is for client messages only.
- Client core: `Message::User` has `images` (`UserImage {mime_type, data: Arc<str>}`, serde default, so old caches load). It reads image blocks from the pi content. `serde` has the `rc` feature now.
- UI model: `model/attachments.rs` (`Attachments`: the type check by file signature (PNG, JPEG, GIF, WebP), at most 4 images, at most 5 MB each, ids, base64 for the request, `block_images` from the merged settings). Unit tests.
- UI views (`views/session/attachments.rs`): the attach button (paperclip icon, tooltip; off when blocked or full), chips with a 44 px preview, name, size and "x" (a click on the preview opens the large view), paste, drop on the desktop, and the large view over the pane (a click closes it). The transcript shows the images of a user message as 96 px tiles above the text. A message with no text has no bubble.
- Send: an image-only prompt can be sent. A prompt with images is always a prompt (`!cmd` and `/action` have no images). The pending merge early return is unchanged and runs before the request. The chips go only after a good send, and only the images that this send took. A failed send keeps them.
- `images.blockImages`: the pane reads it with `pi_settings` (merged value) when it opens and when the user presses the button. The cached settings win. A user without the right to read the settings (the call needs config edit rights) gets "allowed", and pi decides. A blocked setting turns the button off, and paste, drop and send show the text "Images are blocked in the pi settings (images.blockImages)."
- Fixture: the prompt body is recorded (`prompt_bodies()`), `set_workspace_pi_setting`, and the user message has the image blocks, as pi stores them. The reply says "I got N image(s)."
- Tests: 6 GPUI tests in `views/images_tests.rs` (attach and remove, send with the images in the request and an image row with the large view, image-only send, paste with text, the limits for type, count and size, `blockImages` for the button and for paste), a model test for the row, unit tests for the attachments and the client core parser.
- Checks: `scripts/check-all.sh` and `ui/web/build-web.sh release` pass (after the merge of `main`).

### Not done

- No live check on the local stack, no rebuild, no deploy. No check in Chrome (the orchestrator does it).
- The new-session draft has no attach button (its API has no images). Side chat tabs and the main pane have it.
- No test for the web chooser, the web drop, and the desktop file chooser and drop (they need a browser or a native window).
- No test for "send blocked by a setting that changed after the attach", and no test of the pending merge together with images. The code path is one check before the request.
- Pasting a copied file from Finder (a `ExternalPaths` clipboard entry) is not handled. Only image data is.
- The transcript images come from the pi message content. A prompt from before this item, or an image that pi drops, has none.

### Check for the orchestrator (Chrome, model `strata`)

I do not know if `strata` has vision. Look at the model list in the picker or in `GET /workspaces/{ws}/models`: a model with `image` in its input types has vision. If it has none, check only the request (step 6).

1. Rebuild and redeploy the local stack (the server needs the new body limit). Open a session.
2. The paperclip is the first control in the prompt card footer. Hover it: "Attach images". Click it: the browser file chooser opens. Choose 2 PNG or JPEG files: two chips with a preview, name, size and "x". "x" removes a chip. Choose a text file or a file of more than 5 MB: an error line shows and no chip is added. Choose 5 files: the error "A prompt can have 4 images at most."
3. Paste: copy an image (a screenshot) and press Ctrl/Cmd+V in the prompt box: a chip "pasted-1.png". Text that came with the paste goes into the box.
4. Drop: drag an image file from the desktop onto the page while the prompt box has focus: a chip shows. A drop while another input has focus is not supported. A drop of a text file does nothing.
5. Type "what is in this image?" and press Enter. The chips go. The user message shows the preview tiles above the text. A click on a tile opens the large view. A click anywhere closes it. Reload the page: the images should still be in the user message (they come from the pi history; I did not check this on a real pi).
6. Request check without vision: in the browser network panel, the request `POST /api/v1/sessions/<id>/prompt` has `images: [{mime_type, data}]`. With a vision model the answer describes the image.
7. Image-only prompt: attach one image, leave the text empty, press the send button. It works.
8. `images.blockImages`: in the workspace pi settings, set `images.blockImages` on (the form key may have another label). Reload the session. The paperclip is grey with a tooltip. A paste shows the error. Turn the setting off again.
9. A window of 390 px: the chips wrap above the card, and the attach button stays in the footer.

### Orchestrator check (2026-11-29)

Local stack, Chrome, model `strata` (`iq3_s`). The model list has no input types, and pi does not give the images to this model. The model said that it got no image. So the check covers the request and the UI only.

- API: `POST /sessions/{s}/prompt` with `images: [{mime_type, data}]` gives 200. The pi user message has the text block and the image block.
- Paste: a synthetic `paste` event with a PNG file adds the chip "pasted-1.png" with a preview.
- Drop: a synthetic `drop` on the canvas adds a chip. 3 more images give 4 chips and the error "A prompt can have 4 images at most." The paperclip goes grey at 4.
- "x" removes a chip. Enter sends text and 3 images. The chips clear, and the user message shows 3 tiles.
- A click on a tile opens the large view. A click closes it. A small image shows at its own size (no scale up).
- Image-only prompt: the send button sends an empty text block and the image.
- Reload: the tiles come back from the pi history.
- `images.blockImages: true` in the workspace settings.json, then a reload: a paste shows "Images are blocked in the pi settings (images.blockImages).", and the paperclip shows the same tooltip. I removed the key after the check.
- 390 px, DPR 3, touch emulation: 3 pasted chips wrap in two lines above the prompt card. The paperclip stays in the footer.

Not checked: the browser file chooser (CDP cannot open it), a real OS drag, a model with vision.

## Follow-ups

- A web drop captures the focused input only when the reads end (see Review). A fix in `gpui_web` can capture the handler at the drop time, or Perry can add its own drop target for the pane.
- Add an attach button to the new-session draft when the create call takes images.
- Show an image of the clipboard that came as a file (Finder copy) and a paste of a URL.
- A "paste image" menu entry for touch (a phone has no Ctrl+V): the attach button works there.
- The transcript could show the file name or the size on the large view, and it could use Escape to close it.
- A dropped file gets the name "pasted-N", because the drop uses the paste path. Keep the file name of a drop.
- The model list has no input types, so the UI cannot tell the user that the model has no vision. Show a note when the model does not take images.
