# WI-069: Terminal on phones: backspace, focus, extra keys

- Status: in-progress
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

## Follow-ups
