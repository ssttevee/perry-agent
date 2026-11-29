# WI-042: UI shell v2 (theme, icons, layout, right panel frame)

- Status: in-progress
- Wave: 8b
- Depends on: WI-031
- Path: `ui/perry-ui`, `ui/desktop`, `ui/web`
- Branch: ssttevee/ui-shell-v2-frame

## Goal

Make the visible base of the new UI on the interfaces of WI-031: the theme with light and dark, the icons, the window layout with the top bar and the right panel frame. See `docs/design-v2.md` sections 3, 8.1 and 10.1.

## Scope

- Theme: the tokens of section 9.5 for light and dark, and the "System" choice (desktop: the OS appearance from GPUI; web: `prefers-color-scheme`). Store the choice in the local settings (desktop: client cache; web: `localStorage`). Update all current views to use tokens, not fixed colors.
- Icons: a GPUI `AssetSource` for the desktop and the web with the Lucide SVG icons that the views of iteration 2 need (gear, plus, search, filter/folder, chevrons, x, check, undo, terminal, file, file-diff, folder, git-branch, bot (delegate), circle-stop, arrow-up, copy, refresh, panel-right, clock). Keep the Lucide license file. A small `icon(name)` helper.
- Layout: sidebar (256 px) | main column with a 52 px top bar | right panel. The top bar shows the session title, the project and the branch, and the right panel toggle.
- Right panel frame on the tab model of WI-031: the tab bar (section 8.1), the "+" menu, the resize handle (360 px to 70 %), the overlay sheet below 980 px and the full-screen sheet below 700 px. Placeholder content for the tab kinds. The width and the open state go into the local settings store.
- Router views: `Draft` shows a placeholder until WI-034. `Settings` hides the sidebar and hosts the current settings pane until WI-033. A "Settings" button at the bottom left of the sidebar.
- Keys of section 3: `mod+alt+b`, `mod+,`, `Escape` in settings (the others come with their items).
- Keep all current functions working (tree, sessions, settings, dialogs, the phone layout).

## Acceptance criteria

- GPUI tests: theme switch, right panel open/close/resize limits, tab list per session, settings route and back with `Escape`, the narrow layouts.
- The web build works (`ui/web/build-web.sh`), and the icons show on the web.
- `ui/` passes fmt, clippy and tests, and the wasm check of `scripts/check-all.sh`.

## Log

### Plan (codex/gpt-6.1-terra, high)

- Theme: keep `Theme` as the GPUI global and the field names. Add the tokens of section 9.5, with `light()` and `dark()`. `ThemeChoice` (Light, Dark, System) is a `SettingKey` with the default System. System follows the GPUI window appearance with `observe_window_appearance`. The pinned `gpui_web` already reads `prefers-color-scheme`, so the web build needs no extra code.
- Icons: a static table with `include_bytes!` behind an `AssetSource`, an `icon(name)` helper on `svg()`, and `with_assets` on the desktop and the web application.
- Shell: 256 px sidebar, 52 px top bar, Draft placeholder, Settings hides the sidebar, Settings button at the bottom of the sidebar, actions and key bindings for `mod+alt+b`, `mod+,` and `Escape` (the guard applies).
- Right panel: `PanelModel` per session, 40 px tab bar, "+" menu, 4 px handle with a drag that clamps the width (360 px to 70 %), overlay sheet below 980 px, full-screen sheet below 700 px. Keys for the width and the open state in the local settings.
- Flaky test: the likely cause is `store_model.rs`. A GPUI foreground task awaits the store change channel, and a tokio worker wakes it while the test scheduler runs on another thread. Confirm by repeated runs, then give tests a way to avoid the wake from the tokio thread.
- Tests: theme switch and System, panel toggle, persistence, drag limits, tab isolation, settings route and Escape, widths around 980 px and 700 px, and a pure test of the width clamp.
- Risks: the lifetime of the appearance subscription, a pointer release outside the handle, the guard on the way back from Settings.

