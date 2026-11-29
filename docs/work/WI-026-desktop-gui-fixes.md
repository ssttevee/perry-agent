# WI-026: Desktop GUI fixes from the agent GUI checks

- Status: done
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

### Done

- Copy: `SessionPane` has a focus handle. A wrapper around the transcript list holds the `SessionPane` key context, the focus tracking and the copy action. GPUI focuses a tracked element on mouse down, so a drag selection plus Cmd+C copies. The prompt input is outside the wrapper. It keeps its focus and its own copy binding. A first try put the focus tracking on the whole pane. That took the focus from the input on a click in the input, so I moved it to the wrapper.
- The key bindings are now in `views::bind_keys`, which `install` and the tests both use.
- Dialog: `modal_with_footer` limits the card to the window. The body scrolls. The footer with the buttons stays visible. All five dialogs and the extension dialog in the session pane use it. The title has a maximum height, so a long agent title cannot push the footer out.
- Tests: a GPUI test selects text with mouse events, checks the focus, presses Cmd+C and reads the clipboard. It also checks that a click in the input returns the focus and that the input copies its own selection. A second test checks the footer bounds of four dialogs at 800 x 500. I checked that both tests fail without the fix.
- Repaint: I read `render_tabs` and the other click handlers in `views/app.rs`. Every handler that changes state calls `cx.notify()`. The tab click sets `self.tab` and notifies. The store model collects changes for 33 ms before it tells the views, which is too short to see. I found no code cause. The delay may come from the screenshot timing of the agent. I changed nothing for this.
- Code review (codex/gpt-6.1-terra): one finding about a long dialog title (fixed) and one about a missing prompt copy test (added).

### Not done

- I did not run the real app. The tests use the GPUI test platform.
- The test finds the transcript text by scanning mouse positions. It does not use fixed positions.

## Follow-ups

- Check the repaint delay again with the macOS app bundle. Record a frame time if the delay stays.
- GUI check round 5 (Codex computer use, app bundle, after the merge): reply copy, prompt copy, small dialogs, worktree session, streaming and the sidebar tabs all passed. Early in the run, some clicks and prompt edits took effect but the view did not update until a later action or a window resize. The tab check later in the same run updated at once. A possible cause is the delivery of events to a window that is not key (the agent clicks in the background). Check it by hand with the window in front before you treat it as an app bug.
- Repaint check with the window in front (2026-11-29): not done. After the dev bundle fixes (stop a stale copy, CA inside the bundle), the window was on screen (window server: owner "Perry Dev", layer 0), but the Codex computer-use tool answered `cgWindowNotFound` to six `getApp` calls by name and bundle id. A person must do this check by hand: click the tabs, tree arrows, sessions and settings, and type in the prompt, with the window in front.
