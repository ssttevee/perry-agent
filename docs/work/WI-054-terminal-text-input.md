# WI-054: Terminal text input

- Status: done
- Wave: 12
- Depends on: —
- Path: `ui/terminal`, `ui/perry-ui` (`views/panel/terminal.rs`)
- Branch: ssttevee/fix-terminal-text-input, ssttevee/fix-terminal-text-input-2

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

Plan (design agent, codex/gpt-6.1-terra, high). Short form:

- Root cause 1: `marked_text_range` returned `None` and `replace_and_mark_text_in_range` did nothing. `gpui_web` commits a `compositionend` only when a marked range exists (`events.rs`, `register_composition_end`). So an IME commit was dropped. It also gave no preedit display.
- Root cause 2 (not in Perry): `gpui_web` sends the first key of a composition as plain text before `compositionstart` (`register_key_down`). This is the `nihongo` to `n日本語` bug.
- Plan: a state machine without GPUI for the composition; one ordered path to the PTY; a preedit display; unit tests, a GPUI test with the fixture echo, a browser check.

What I did:

- `ui/terminal/src/text_input.rs` (new, no GPUI): `TextInput` keeps the marked text and its selection. `mark` (replace all or a UTF-16 range), `commit`, `unmark` (keeps the text and gives the bytes), `snap` and `text_for_range` (UTF-16 ranges stay on character boundaries). 8 unit tests: preedit is not output, commit, unmark, range edits, selection, surrogate pairs, dead keys.
- `TerminalView`: `EntityInputHandler` now reports the marked range, the selection, and the marked text. A commit (`replace_text_in_range`) and `unmark_text` send UTF-8 through `send`, the same path as keys and paste, in call order. Preedit updates send nothing. The preedit shows at the cursor, underlined, over a background (also over a wide cursor).
- GPUI test `keys_and_text_commits_reach_the_terminal_in_order` (fixture echo terminal): keys, non-ASCII commits, box-drawing and quotes, a dead key, an IME composition with updates, `unmark_text`, and paste. The echo is in order and the preedit is not sent.
- `ui/web` terminal demo: it records the input bytes in `data-terminal-input` of `<html>`, so a browser check can read them without a server.

Browser check (Chrome 152 through puppeteer-core, `#terminal-demo-text`, my own static server):

- The exact command of this item, typed with `page.keyboard.type`, arrived at the view complete and in order: quotes, `\e`, and the box-drawing characters. This was also true for the code before this work item (I rebuilt it to compare). So the view input path (key down and insert text) was not the cause of the scramble in the full stack.
- IME with CDP `Input.imeSetComposition` (`に`, `にほ`, `にほんご`) and `Input.insertText` (`日本語`): nothing arrives during the composition, the preedit shows at the cursor, the commit arrives once, and typing goes on in order (`ab` + `日本語` + `cd`).

Not found: I could not reproduce the scramble in the full stack (it needs the real server and runner; I did not run `--docker`). The transport is ordered in the code I read: one `ActorCmd` queue in client-core, one sequential reader of the WebSocket in the server, and an inline write in the runner. The token bucket (1 MiB/s) is not the cause for typed text. Open ideas for the orchestrator check: the screen of the full stack may show readline redraws of a long line when the size of the PTY and the size of the view differ (the scramble looked like cursor movement of the shell, not like lost input); terminal replies (`after_feed` emits them as `Input`) can come between typed keys. Please repeat the browser check with the new build and, if it still fails, trace the `terminal_input` calls (`RUST_LOG`) to see the bytes at each step.

Not fixed: the first key of an IME composition (`nihongo` gives `n日本語`). The cause is in the Zed pin (`gpui_web`), and the Perry code cannot know that a key starts a composition. The likely fix is upstream: do not insert text when the key code is 229 or the key is `Process`. See WI-029.

Review (codex/gpt-6.1-terra, high): 5 findings, all fixed.

- High: `unmark_text` dropped the marked text. It now commits it (a platform that accepts the preedit as it is).
- High: `replace_and_mark_text_in_range` ignored the range. `mark` now replaces the range inside the marked text.
- Medium: the selection of the input method was ignored. It is stored and reported.
- Medium: UTF-16 ranges could split a surrogate pair. `snap` and `text_for_range` keep pairs whole, and `adjusted_range` agrees.
- Medium: a short preedit left half of a wide cursor visible. The background is now at least as wide as the cursor.

Checks: `ui/` fmt, clippy, tests and the wasm check pass; root fmt and clippy pass; `ui/web/build-web.sh release` works; the browser IME check passes again with the final build. `scripts/check-all.sh` passed once. In a later run the root test `perry-client-core` `rev::a_list_that_was_made_before_an_event_does_not_remove_the_new_session` timed out at "reconnect" (5 s wait) while the machine load was about 60 (parallel agents). I did not change that crate. Treat it as load-sensitive.

Second round (orchestrator check on the full stack): `echo x│y` gave `x yecho`, and the long command of this item scrambled. Branch `ssttevee/fix-terminal-text-input-2`.

Cause: not in the UI. The runner started the shell without a UTF-8 locale (the runner container sets no `LANG`; the bash 3.2 of macOS has the same problem). Readline then reads each byte of a UTF-8 character with the high bit as a meta key. The first byte of `│` (0xE2) is `backward-word`, so the cursor jumped and the line changed order. I reproduced it with a PTY script: `/bin/bash` with no `LANG` gives `echo x\b\a\ayx...`, with `en_US.UTF-8` it works. ASCII text, and the earlier demo bytes, were fine because the bytes were right all along. This also explains the scramble of the long command (box-drawing characters).

Fix (small, so no plan delegate):

- `crates/perry-runner/src/terminal.rs`: `utf8_locale_override` gives a UTF-8 locale when the effective locale (`LC_ALL`, then `LC_CTYPE`, then `LANG`) is not UTF-8. It sets `LC_CTYPE` (only the character handling changes), or `LC_ALL` when `LC_ALL` is set. The fallback is `C.UTF-8` (`en_US.UTF-8` on macOS).
- `docker/runner/Dockerfile`: `ENV LANG=C.UTF-8`.
- Tests: `a_non_ascii_character_reaches_the_shell_whole` (real PTY and bash, `echo x│y日本😀`; it fails without the fix when the host has no UTF-8 locale, which I checked with `env -u LANG -u LC_ALL -u LC_CTYPE`), and `locale_tests` for the rule. On a host with a UTF-8 locale the PTY test passes without the fix, so the rule tests carry the regression there.

Review (codex/gpt-6.1-terra, high): 3 findings.

- Medium: `LC_ALL` changed all categories. Fixed: `LC_CTYPE` is the default variable.
- Medium: the PTY test follows the host locale. Not changed (the runner cannot take an env from a test without a new option). I documented it in the test and added the rule tests.
- Medium: a UTF-8 name that is not installed (`missing.UTF-8`) is not detected. Not fixed: it needs a `locale -a` check. It is a rare setup error of the user.
- Note: `portable-pty` does not set `IUTF8`. On Linux, canonical-mode erase can remove one byte of a multibyte character. Readline does its own editing, so it does not matter for bash.

## Follow-ups

- WI-029 / upstream: IME first-key bug in `gpui_web` (key code 229). A Zed patch or a newer pin is needed.
- Find the cause of the scramble in the full stack (see "Not found" above) if the orchestrator check still shows it.
- `IUTF8` on the PTY of the runner (only matters for programs that use the line discipline erase).
- A real-IME check on macOS (Chrome and Safari) of the preedit and of the commit with Enter.