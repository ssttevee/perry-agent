# WI-043: UI fixes and session view polish

- Status: in-progress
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
