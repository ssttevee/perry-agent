# WI-043: UI fixes and session view polish

- Status: done
- Wave: 11
- Depends on: —
- Path: `ui/perry-ui`, `ui/terminal` (palette API only), and for sender names `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: `ssttevee/implement-wi-043-ui-fixes`

## Goal

Fix the UI bugs 1, 2, 4, 6, 9 and 10 of `docs/design-v3.md` section 2, and do the session view row of section 7.

## Scope

- Bug 1: the tab "x" sits over the kind icon in the same 16 px slot, inside the tab. Check the tab bar against T3 Code (`apps/web/src/components/RightPanelTabs.tsx` in the reference clone).
- Bug 2: the draft project list shows only the projects of the current workspace, by project name. (WI-046 adds "No project (chat)" to this list later; keep the list easy to extend.) Do not change the model and thinking controls: WI-045 owns them.
- Bug 4: the terminal view takes its colors from the Perry theme: background, foreground, cursor, selection, and a light and a dark 16-color palette. It follows a theme change at once. This item owns the `perry-terminal` palette API; WI-048 (parallel) owns the drawing code.
- Bug 6: find why a click on the Working or Settled shelf hangs the app (web and desktop), and fix it. Add a test that toggles each shelf.
- Bug 9: a thinking icon (Lucide `brain`) for thinking rows; the language in the code block header; the delegate tab shows the parent model when the delegate has none.
- Bug 10: check whether the first click on the "+" menu over a focused terminal is lost in a normal browser window; fix it if it is.
- Section 7 (session view): sender names and local time in the hover row of user messages (`session_prompts` has the user; add `GET /sessions/{s}/prompts` → `{items: [{user_id, display_name, kind, sent_at, text}]}` or the equivalent, and match the prompts to the user messages by order and text); clickable links in markdown (open with the host `open_url`); `Escape` closes dialogs and popovers, and Tab moves through the fields in order; a delegate in the main view hides Archive and the settle key and shows a link to its parent; repeated provider errors of one turn fold into one error row with a count.

## Acceptance criteria

- GPUI tests for each fix where the fixture can show it (tab "x" hit area, project list, shelf toggles, terminal colors follow the theme, links, `Escape`, error fold, delegate main view).
- `ui/` passes fmt, clippy and tests, and the wasm check. The web build works.
- The orchestrator checks the fixes in Chrome after the merge.

## Log

### Plan (codex gpt-6.1-terra, high)

1. `ui: fix shelf toggle hang`: a GPUI test that clicks each shelf, draws, and checks the saved state. Isolate the cause (settings write, scroll container with a relative maximum height, chevron).
2. `ui: fix panel tab close hit area`: put the icon and the "x" in one positioned slot. Hit test.
3. `ui: limit draft projects to the workspace`: `project_choices` takes the current workspace. Project name only.
4. `terminal: add theme palette`: palette API in `perry-terminal`; map the Perry theme; update on theme change.
5. `ui: polish thinking and code headers`: `brain.svg`; find where the code language is lost.
6. `ui: show the parent model for delegates`.
7. `ui: fix panel menu focus handling`: reproduce first, then fix.
8. `server: expose session prompt authors`: `GET /sessions/{s}/prompts`, client-core call, fixture route.
9. `ui: show prompt sender and local time`: match by order and text; no author when the match is uncertain.
10. `ui: open markdown links` through `Host::open_url`.
11. `ui: close overlays with escape`: topmost overlay first; Tab order.
12. `ui: adjust delegate main view actions`: hide Archive and the settle key, add the parent link.
13. `ui: fold repeated provider errors`: one error row with a count, in one turn only.

### Review (codex gpt-6.1-terra, high)

- Fixed: the scheme check of `host::open_url` cut a string at a byte offset (a panic for a non-ASCII link). It compares bytes now, with a test.
- Fixed: the prompt request of the session pane could be overtaken by a newer one, and a failed request stopped all retries. A request number drops old answers, and an in-flight count stops a request for each refresh. A failure clears the in-flight count, so the next refresh tries again.
- Fixed: the local time offset is now asked for each message time (`Host::utc_offset_minutes(at_ms)`), so daylight saving is right.
- Not fixed: the sender match uses text counts. An old message and a failed prompt with the same text can still swap places. The case needs a message without a prompt and a prompt without a message with the same text. A sure match needs a prompt id in the pi message. See the follow-ups.

### Work done

- Bug 6 (shelf): found the cause with a GPUI test that clicks the headers. `group_hover(.., |s| s.hidden()/flex())` on the time and the Settle or Unsettle button changes `display`. GPUI reads the hover state in prepaint and again in paint. When a shelf opens, a row slides under the pointer, and its text is skipped in prepaint but drawn in paint. GPUI panics ("must call prepaint before paint"). On the web the panic stops the app, which looks like a hang. The fix uses `invisible()` and `visible()` with an absolute overlay. The state was saved before the panic, so a reload showed the open shelf. The rule is in `ui/README.md`.
- Bug 1 (tab "x"): same cause and same fix. The "x" lies over the icon in one 16 px slot, with a test for the layout and the click.
- Bug 2: the draft list shows the projects of one workspace by project name (`workspace_project_choices`, `DraftPane::set_workspace`). The shell sets the workspace of the sidebar. `DraftPane::choices` is the one place for WI-046 to add "No project (chat)".
- Bug 4: `perry_terminal::Palette` (light and dark), `TerminalModel::set_palette`, `TerminalView::set_palette`, `Theme::terminal_palette`. The terminal tab sets the palette at each render. Frame has `cursor_color`. The drawing code of WI-048 changed in two places only (selection and cursor color).
- Bug 9: `brain.svg` (lucide-static 1.84.0, ISC) for thinking rows. The code header shows the first word of the info string, or "text" when the fence has no language. The delegate bar uses `Snapshot::model_label` (own model, else the parent model, else "default model").
- Bug 10: no repro. A GPUI test shows that the first click on "+" opens the menu while a terminal has focus. The mouse handlers of the terminal only act inside the terminal bounds. The orchestrator must check this in Chrome.
- Section 7: `GET /sessions/{s}/prompts` (`SessionPromptItem`, `api/prompts.rs`, client-core `session_prompts`, fixture route, server test); sender names and local time in the hover row (`model/senders.rs`, `Host::utc_offset_minutes`, desktop with `chrono`, web with `js-sys`); clickable links (`SelectableText::with_links`, only `http`, `https` and `mailto`); `Escape` (`CloseOverlay`) and Tab in dialogs; a delegate in the main view has no Archive, ignores the settle key and shows "Open parent"; repeated errors of one turn fold into one row with a count (`Row::Error.count`).

### Not done

- Tab does not reach the buttons of a dialog (only the text fields are tab stops).
- Escape does not close the right panel sheet of a narrow window.
- Sender names show only for messages that match a recorded prompt. Messages from before this endpoint, and ambiguous matches, show no name (the old "You" label is gone).
- The terminal uses the Perry `bg` token as its background. The ANSI colors are fixed sets, not derived from the theme.

## Follow-ups

- A prompt id in the pi user message (or in the entries) would give a sure match for senders.
- Make the buttons of dialogs tab stops that Enter and Space activate.
- Fixture: `create_session` with a prompt does not record the prompt for `GET .../prompts`.
- Check in Chrome: shelf click (Working and Settled, light and dark), tab "x" hover, the first click on "+" over a focused terminal, and the terminal colors in the light theme.
