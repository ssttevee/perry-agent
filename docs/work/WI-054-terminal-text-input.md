# WI-054: Terminal text input

- Status: in-progress
- Wave: 12
- Depends on: —
- Path: `ui/terminal`, `ui/perry-ui` (`views/panel/terminal.rs`)
- Branch: ssttevee/fix-terminal-text-input

## Goal

Text that the browser gives through the text input path (characters that need a composition: dead keys, an IME such as Japanese, non-ASCII characters, the emoji picker) must reach the shell complete and in the right order.

## Found in the browser check (2026-11-29)

In Chrome on the local stack, the terminal got this command (typed by puppeteer, which sends key events for ASCII keys and an insert-text event for other characters):

```
printf '\e[1mbold\e[0m \e[3mitalic\e[0m \e[31mred\e[32mgreen\e[0m\n'; printf '┌──┬──┐\n│ab│cd│\n└──┴──┘\n'
```

The shell received `printf \nab\e[31m red\e[32mgreen\e[0m\n'; cdprintf\n \e[3mitalic\e[0m\e[1mbold\e[0m\n ...`: parts of the line were out of order, most quotes were gone, and the box-drawing characters were missing. Plain ASCII without quotes (`echo abc… 0123…`) arrived correctly.

## Scope

- Find the input paths of `TerminalView` (key down with the key encoder, the GPUI `InputHandler` / `replace_text_in_range` and the IME marked text, paste) and why a character can take a slower path or be dropped. Check the hidden textarea handling of `gpui_web` (Zed pin `crates/gpui_web/src/events.rs`, `ime_mirror.rs`) for the key-down / composition / insert order.
- Send all text for the PTY through one ordered path. Characters that the key encoder does not produce (an IME commit, a dead-key result, non-ASCII text) go to the PTY as UTF-8 in the order the user typed them. A key that starts a composition must not also send its own byte.
- Show the IME marked (preedit) text at the cursor while a composition runs; nothing goes to the PTY before the commit.
- Desktop and web.

## Acceptance criteria

- Unit tests of the input logic (an ordered mix of key events and text commits, a dead-key sequence, an IME commit, non-ASCII text) without GPUI where possible.
- A GPUI test with the fixture echo terminal: the echo of a mixed sequence is in order.
- A browser check by the orchestrator with the same command as above.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log
