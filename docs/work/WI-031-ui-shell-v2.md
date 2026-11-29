# WI-031: UI shell v2 (theme, icons, layout, right panel frame)

- Status: todo
- Wave: 8
- Depends on: —
- Path: `ui/perry-ui`, `ui/desktop`, `ui/web`
- Branch:

## Goal

Make the base of the new UI: the theme with light and dark, the icons, the window layout with the top bar and the right panel frame, and a module layout that lets the wave 9 items work in parallel. See `docs/design-v2.md` sections 3 and 8.1.

## Scope

- Theme: the tokens of section 9.5 for light and dark, and the "System" choice (desktop: the OS appearance from GPUI; web: `prefers-color-scheme`). Store the choice in the local settings (desktop: client cache; web: `localStorage`). Update all current views to use tokens, not fixed colors.
- Icons: a GPUI `AssetSource` for the desktop and the web with the Lucide SVG icons that the views of iteration 2 need (gear, plus, search, filter/folder, chevrons, x, check, undo, terminal, file, file-diff, folder, git-branch, bot (delegate), circle-stop, arrow-up, copy, refresh, panel-right, clock). Keep the Lucide license file. A small `icon(name)` helper.
- Layout: sidebar (256 px) | main column with a 52 px top bar | right panel. The top bar shows the session title, the project and the branch, and the right panel toggle.
- Right panel frame: the tab bar (section 8.1), the "+" menu, the resize handle (360 px to 70 %), the overlay sheet below 980 px and the full-screen sheet below 700 px. A tab trait or enum so that WI-036, WI-038 and WI-041 add their tab content in their own files. The tab list is per session. Placeholders for the tab kinds.
- Main view router: `Session`, `Draft` (a placeholder for WI-034), `Settings` (it hides the sidebar; a placeholder that hosts the current settings pane until WI-033). A "Settings" button at the bottom left of the sidebar.
- Keys of section 3: `mod+alt+b`, `mod+,`, `Escape` in settings (the others come with their items).
- Module layout: split `views/app.rs` into `views/shell.rs` (layout and router), `views/sidebar/` (keep the current tree code there until WI-032 replaces it), `views/settings/` (exists), `views/session/` (transcript and prompt box), and `views/panel/` (tab bar and one file for each tab kind).
- Keep all current functions working (tree, sessions, settings, dialogs, the phone layout).

## Acceptance criteria

- GPUI tests: theme switch, right panel open/close/resize limits, tab list per session, settings route and back with `Escape`, the narrow layouts.
- The web build works (`ui/web/build-web.sh`), and the icons show on the web.
- `ui/` passes fmt, clippy and tests, and the wasm check of `scripts/check-all.sh`.

## Log
