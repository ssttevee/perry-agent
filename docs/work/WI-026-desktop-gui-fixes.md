# WI-026: Desktop GUI fixes from the agent GUI checks

- Status: in-progress
- Wave: 6
- Depends on: WI-022, WI-023
- Path: `ui/perry-ui`
- Branch: ssttevee/fix-desktop-gui

## Goal

Fix the desktop problems that the computer-use GUI check (Codex, 2026-11-28) found against the real stack.

## Scope

- Copy from the transcript: a drag selection in a reply and Cmd+C do not write the clipboard. Cause (from code reading): the `secondary-c` binding for `CopySelection` is in the `SessionPane` key context, but the session pane has no focus handle. A mouse selection does not move focus into the pane, so the action is not on the dispatch path. When the prompt input has focus, its own `Copy` binding wins. Make a mouse down in the transcript focus the pane (or the selectable text), and make Cmd+C copy the transcript selection. Keep input copy working when the input has focus and a selection.
- Dialog layout: at a window size of about 800 x 600, the "New session" dialog extends below the window and clips its buttons. Limit the dialog height to the window, and scroll the body. Check the other dialogs the same way.
- Slow repaint: the agent saw delayed visual updates after some clicks (the Tree tab switched after a delay). Look for a missing `cx.notify()` or a state change that renders only on the next event. If you find no cause, record what you checked.

## Acceptance criteria

- A GPUI test: select text in the transcript with mouse events, dispatch the copy key, and read the test clipboard.
- A GPUI test: the New session dialog at a small window size keeps its buttons inside the window (or a layout check of the dialog style).
- `ui/` passes fmt, clippy and tests.

## Log

### Plan (from codex/gpt-6.1-terra, design review)

- Copy: add a focus handle to the session pane. Track it on an element that holds the key context. Focus it on a mouse down in the transcript. Keep the input out of that element, so the input keeps its focus and its own copy binding. Test with real mouse and key events.
- Dialog: limit the modal card to the window. Scroll the body. Keep the action buttons in a footer that stays visible. Test the footer bounds at a small window size for every dialog.
- Repaint: trace the tab click path. Add `cx.notify()` only where it is missing. If there is no cause, record what was checked.

## Follow-ups
