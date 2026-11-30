# WI-098: Phone terminal: width, extra prompt, keyboard focus

- Status: in-progress
- Wave: 27
- Depends on: —
- Path: `ui/perry-ui/src/views/panel/terminal.rs`, `ui/perry-ui/src/views/panel/terminal/`, the web host (`ui/perry-web`, `index.html`), `perry-ui` host code
- Branch: ssttevee/fix-phone-terminal-input

## Goal

See `docs/design-v6.md` section 11.4. The user's screenshot (Pixel, Chrome): four prompt lines `root@295033ad90e8:/ws/worktrees/hello/s-4734dca3#` that fill the width exactly, then `p` and `wd` on two lines after the typed `pwd`.

## Scope

- Find why typed text goes to wrong lines when the prompt fills the width. Compare the columns and rows that the client sends (`terminal_resize` or the open size) with the columns that it draws (cell width, font metrics, device pixel ratio, scroll bar, padding). Fix it so that both are the same. Also check the case where the soft keyboard changes the height.
- Find why a close of the panel or a tab switch and a return adds an extra prompt line (for example a resize to a different size and back, or a second replay). Fix it.
- When the Android soft keyboard hides, the terminal must lose focus (or know that the keyboard is gone), so that a tap opens the keyboard again. Look at `visualViewport` resize, the hidden input `blur`, and how the web host gives focus to the terminal input.
- WI-096 changes the panel tabs at the same time. Keep your changes to `panel/mod.rs` and `tab_menu.rs` small.

## Acceptance criteria

- Tests for the size calculation (cols and rows from a width, a height and the cell size).
- A Chrome check at 390 px with touch emulation (see the orchestrator scripts in the log of WI-085 for the method): a prompt that fills the width, then typed text on the right line; no extra prompt after a tab switch.
- The keyboard case cannot be tested in desktop Chrome. Write in the log what the code does, and what the user must test on the Pixel.
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
