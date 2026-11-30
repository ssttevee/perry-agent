# WI-069: Terminal on phones: backspace, focus, extra keys

- Status: done
- Wave: 19
- Depends on: —
- Path: `ui/perry-ui/src/views/panel/terminal*`, `ui/web` (text input host code), `ui/vendor/gpui_web` (only if needed), `ui/terminal`
- Branch: ssttevee/terminal-phone-keys

## Goal

Fix the phone terminal problems 5 to 7 of `docs/design-v5.md` section 2, and add the extra key bar of section 2.1.

## Scope

- Backspace on Android: handle `beforeinput` / `input` with `inputType` `deleteContentBackward` (DEL `0x7f`), `deleteWordBackward` (Ctrl-W `0x17`), `insertLineBreak` (CR), and `keyCode 229` key events with no key value. Check the WI-054 text input path first.
- Keyboard focus: a tap on the terminal opens the software keyboard again also when the hidden input still has the focus.
- Extra key bar (section 2.1): Esc, Tab, sticky Ctrl, Alt, Shift (double tap locks), arrows, Home, End, PgUp, PgDn; an "Fn" key opens a second row with F1 to F12, Ins, Del and some symbols. Use the existing key encoder, so that the app cursor mode works. A tap on the bar keeps the focus and the keyboard.
- The bar shows when the terminal has the focus on a touch device and at narrow width. A toggle in the terminal tab menu shows it on the desktop.

## Acceptance criteria

- Unit tests: the input type mapping, the sticky modifier state, the bytes of each bar key (with and without the app cursor mode and with modifiers).
- GPUI tests: a tap on a bar key sends the bytes and keeps the focus.
- A CDP check at 390 px, DPR 3, touch: synthetic `beforeinput deleteContentBackward` deletes a character in a shell; the bar keys work. Describe it in the log.
- `ui/` passes fmt, clippy and tests.

## Log

Plan (design agent, codex/gpt-6.1-terra, high). Short form:

- Cause of backspace: Gboard on an empty mirror sends a key event that `register_key_down` leaves to the browser (touch, keyboard armed), and the browser has no text to delete, so no `input` event follows. The terminal has no text, so the mirror is always empty.
- Plan: the keys go through the key path when the mirror has no text; `beforeinput` delete types map to keystrokes; the reopen check refocuses when there is no proof that the keyboard is open; the bar is a GPUI part of `TerminalView` with a state machine without GPUI (`ui/terminal/src/keybar.rs`) that builds `KeyInput` for the existing encoder.
- The plan said that an empty mirror must not mean "terminal". I kept the rule because a delete in an empty editor does nothing in the editor, and `InputHandler` has no way to mark a stream input.

What I did:

- `ui/vendor/gpui_web` (listed in `PERRY.md`, item 5): `edit_key_needs_key_path`, `deletion_keystroke` (backspace, Ctrl-W, Ctrl-U, Delete, Alt-D) and `keyboard_may_be_closed` (a refocus in `show_virtual_keyboard` when the mirror is empty and `keyboard_height` is not at least 1). New functions; the call sites have small edits.
- `ui/terminal/src/keybar.rs` (no GPUI): the keys of both rows, `KeyBar` (sticky Off, Once, Locked; a double tap within 400 ms locks), `bar_key_input`, `text_key_input`. 10 unit tests with the real encoder: bytes of each key (normal and app cursor mode, Ctrl, Shift, Alt), symbols, sticky transitions.
- `TerminalView`: renders the bar under the grid (it wraps; row 2 opens from Fn); a tap sends the bytes, keeps the focus and stops the event, so no focus change and no mouse report. A sticky modifier applies to the next typed key (`on_key_down`) or the next committed character (`replace_text_in_range`). Text that cannot use it clears it. `set_key_bar(auto, forced)`.
- `perry-ui`: the bar shows when the terminal has the focus on a narrow window or on a touch device (new `Host::touch_device`, web: `(pointer: coarse)`), or always after the user taps the "Keys" toggle in the corner of the terminal tab (desktop only). The panel tab menu of WI-068 does not exist yet, so the toggle is a button in the terminal tab. Follow-up: move it to the tab menu.
- `ui/web` terminal demo: it shows the bar.

How I checked it:

- Unit tests and the GPUI test `a_bar_key_sends_its_bytes_and_keeps_the_focus` (tap, bytes, focus, sticky Ctrl on a typed key, no leak after text with no key). The test calls `tap_bar_key`; it does not click the bar, because a click needs a debug selector that only exists in test builds of gpui.
- Browser (Chrome headless through puppeteer-core, release web build, `#terminal-demo-text`, 390 px, DPR 3, touch emulation, my own static server): the bar shows under the grid. Synthetic `keydown 229` plus `beforeinput deleteContentBackward`, then `deleteWordBackward`, then `keydown Backspace` gave `7f 17 7f` in `data-terminal-input`. A touch tap on the up key gave `ESC [ A`; Shift then Down gave `ESC [ 1 ; 2 B`. The mirror kept the focus. In the demo the box is wider than the phone, so the wrap of the bar was not seen.

Review (codex/gpt-6.1-terra, high): 3 findings, all fixed.

- A sticky modifier leaked after an IME commit or multi-character text. Now such text clears it (GPUI test).
- Line and forward word delete deleted one character. Now Ctrl-U and Alt-D (unit test).
- No automatic bar on a wide touch device. Now `Host::touch_device`.

Not done: a check on a real Android phone with Gboard (the keyboard reopen and the close by the back gesture); a check with the full stack. The reopen fix follows the reasoning of the code, not a measurement.

### Orchestrator check (2026-11-29)

Chrome, local stack (LAN URL), 390 px, DPR 3, touch emulation, a real runner shell:

- The key bar shows in two rows when the terminal has the focus.
- Two taps on "←" moved the cursor two cells, and typed text went in at the cursor.
- With an empty hidden input, two `beforeinput deleteContentBackward` events deleted two characters in the shell.
- Not checked: a real Android keyboard (the user checks on the Pixel 9a).

## Follow-ups

- Check on the Pixel 9a: backspace, the keyboard reopen after a close, the bar taps (the keyboard must stay open), the wrap of the bar at 390 px in the full app.
- Move the "Keys" toggle into the terminal tab menu when WI-068 has the tab context menu.
- A GPUI click test of the bar (needs a debug selector that works in the terminal crate).
