# WI-098: Phone terminal: width, extra prompt, keyboard focus

- Status: done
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

### Causes

1. **Wrong lines for typed text.** The cause was not the width of the drawing. The view draws the same columns that it sends (a Chrome check: the drawn grid, `stty size` and the `terminal_resize` message all say 50 columns at 412 px). The cause was the start size. The client made the terminal at 80x24. Bash started at that size and printed its prompt. The first paint then sent the real size (for example 50 columns). Readline redrew the prompt (`\r ESC[K` and the prompt) without its forced wrap, and kept a wrong idea of the cursor line. A prompt that fills the line exactly then gave `p`, then a line feed, then `wd`. I reproduced it with a local PTY probe (start at 80, resize to 50, type `pwd`: bash sends `p CR LF CR`) and in Chrome at 412 px. A shell that starts at 50 columns sends the forced wrap (`space CR`) after the prompt and shows `pwd` on one line. The model (libghostty) was not at fault: a new test feeds the bash bytes and the result is correct.
2. **Extra prompt line after a close of the panel or a tab switch.** The runner sends `SIGWINCH` at each subscribe, and the view sends its size again when its tab shows. In the broken state of cause 1, each redraw of readline put one more prompt on a new line (the four prompt lines of the screenshot). The key bar also changes the rows (41 with the bar, 46 without), so each focus change is a resize. A shell that started at the right size redraws well on a rows change (it moves up one line, clears and prints the prompt again). The Chrome check shows one prompt and a correct `pwd` after a close and an open of the panel. So cause 1 is also the cause here.
3. **No unfocus when the keyboard hides.** The web host has code that arms the keyboard when a tap hits a text input (`show_virtual_keyboard`). The terminal view keeps the GPUI focus when the keyboard hides (the hide key, the back gesture), and the page gets no event for it. So the focus state did not change, and the key bar stayed. I could not test this in desktop Chrome (no soft keyboard).

### What I did

- `ui/terminal/src/view.rs`: new `cell_size` and `grid_for` (the prepaint uses them), `FONT_SIZE`, and `TerminalElement::watch_keyboard`. When the visible part of the window grows back by 100 px or more (a soft keyboard hides) and the view has the focus, the view calls `window.blur` in a deferred step. The next tap then focuses the view. The web host sees a new text input and opens the keyboard (`text_input_state_changed`, `show_virtual_keyboard`). On a desktop the visible part always equals the window, so nothing happens.
- `ui/perry-ui/src/views/panel/terminal.rs`: `start_size` and `start_grid` give the size that the view will measure (panel width minus 17 px, the window height minus the tab bar and the key bar on a touch device). `create_terminal` sends it, on the home runner and on executors. At 412 px the size is 50x41 and the view measures 50x41. At 360 px it is 43x41, equal to the view. The columns are exact. The rows can be off by one in an unusual layout, and a shell takes this without harm.
- Tests: `grid_for` (whole cells, limits), `keyboard_covers`, `start_grid` (phone, desktop, limits), and a model test for the exact-width prompt.
- Chrome checks (headless Chrome, touch emulation, 412x844 and 360x844, Hello project): the old stack showed `p` and `wd` on two lines. After my change `pwd` is on one line, there is one prompt after a close and an open of the panel, and the first resize equals the create size in columns.
- Redeploys of `perry-server` (the web UI is part of the image): one from this branch at 11:53 (image built with `CACHE_SUFFIX=wi098`, commit `456fca1`), and one from `main` at the end, so that the stack runs `main` again. The Chrome checks ran on the first. The later commits (key bar height 80, zoom check, forget the keyboard state) have unit tests but no Chrome check.
- Review (codex): two findings, both fixed. (1) A pinch zoom shrinks the visible viewport, so a zoom out looked like a keyboard hide: `keyboard_covers` now needs the full width. (2) The keyboard state stayed old while the terminal was not on the screen: `forget_keyboards` clears it when no terminal shows (small change in `panel/mod.rs`, the closed-panel path of `render_panel`).
- Checks: `scripts/check-all.sh` passes. The first run failed on the known flaky test `manage_servers_keeps_the_workspace_and_instance_groups` and passed on the second run.

### What I did not do

- I did not change the runner. Its `SIGWINCH` at subscribe stays: a full-screen program needs it after a new watch. A change of the shell start size is enough for bash.
- I did not try to repair a shell that already started at the wrong size (a terminal made by the old client). A new terminal is right.
- A start size that is wrong in the columns (for example a layout that I did not measure) can still give the old bug. The measured layouts are the phone and the docked panel. A better design makes the server terminal only after the first paint. It needs a pending tab without an id, so it belongs to WI-096 (see Follow-ups).
- The keyboard case is not tested on a real phone.

### What the user must test on the Pixel

1. Make a new terminal (the "+" menu, "Terminal"). The prompt must appear once. Type `pwd`: it must show on one line, also when the prompt fills the width.
2. Close the panel (X) and open the terminal again. Switch to another tab and back. There must be no extra prompt line.
3. Tap the terminal: the keyboard opens and the Keys bar shows. Hide the keyboard (the hide key and then the back gesture). The Keys bar must go away (the terminal lost the focus). A tap on the terminal must open the keyboard again.
4. Rotate the phone or change the browser zoom, then check that typing still works. A terminal from before this change can still show the old fault: make a new one.

### Orchestrator check (2026-11-30)

- Chrome, 390x844 with touch, after the redeploy of `main`: a new terminal starts at 47x41 (`stty size`). With a prompt of exactly 47 columns (`PS1` of x characters and `# `), `pwd` shows on one line and the output is correct. With the normal prompt (it wraps to two lines at this width), a panel close and reopen gives no extra line and no lost line.
- A reopen sends one `terminal_resize` with the same columns (47) and other rows (41 to 46, the Keys bar hides). With the prompt of exactly the full width, the first reopen erased the `pwd` line and its output (bash redrew the prompt some lines higher). A second reopen changed nothing. This looks like the bash redraw of an exact-width prompt after `SIGWINCH`, and not like the client. See Follow-ups.
- Not tested: the keyboard hide and tap on a real phone.

## Follow-ups

- Make the server terminal only after the first paint of the view (a pending tab), so that the start size is always exact (WI-096 owns the tab code).
- The key bar changes the number of rows with each focus change. A fixed key bar space on a touch device would stop these resizes.
- The runner could skip the `SIGWINCH` at subscribe when the watcher is the first one after the start of the shell.
- A prompt of exactly the terminal width loses lines once after a rows-only resize (Keys bar hides). Check whether the runner can skip a `SIGWINCH` when only the rows change by the Keys bar, or keep the rows fixed while the Keys bar shows.
