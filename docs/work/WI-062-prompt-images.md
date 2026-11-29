# WI-062: Prompt images (UI)

- Status: in-progress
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

## Follow-ups
