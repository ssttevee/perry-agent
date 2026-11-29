# WI-042: UI shell v2 (theme, icons, layout, right panel frame)

- Status: done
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

### Review (codex/gpt-6.1-terra, high)

- P2: without a server, the Settings button and `mod+,` did nothing, so the user could not choose a theme on a fresh install. Fixed: the empty state of an app without servers shows the Light, Dark and System buttons. WI-033 must host the theme choice in the settings view without a server target.
- P2: Back or Escape could open a session that was removed while the settings were open. Fixed: `close_settings` also checks that the session exists. Test added.
- No other findings.

### Done

- Theme (`theme.rs`): the tokens of section 9.5 for light and dark, `ThemeChoice` (Light, Dark, System, default System) as the local setting `theme.choice`, and `theme::apply`. System follows the window appearance. The pinned `gpui_web` reports `prefers-color-scheme`, so the web build needs no `web-sys` code. `PerryApp` observes the appearance. The theme fields were renamed (`panel` to `sidebar`, `raised` to `card`, `accent` to `primary`, `accent_bg` to `active`) and all hard-coded colors in views are gone. The settings header has a Theme control.
- Icons: `assets.rs` (static table with `include_bytes!`, so it works on wasm), `widgets::icon`, 24 Lucide icons and the ISC license in `assets/icons/`. The desktop and the web app call `with_assets`. `web/index.html` follows `prefers-color-scheme` for the load screen.
- Layout (`shell.rs`): sidebar 256 px, top bar 52 px (title, project, branch, panel toggle; "Back" in the settings; menu button in the narrow layout). The Draft view shows a placeholder. The settings hide the sidebar. The sidebar has a Settings button at the bottom.
- Panel frame (`views/panel/mod.rs`, `model/panel.rs`): 40 px tab bar, 24 px tabs with the hover "x", "+" menu (Files, Terminal, delegates), 4 px handle with a drag layer, width limits 360 px to 70 %, overlay below 980 px, full-screen sheet below 700 px. The width and the open flag are local settings. The tab entries show a placeholder text.
- Keys: `mod+alt+b`, `mod+,` and `Escape` in the settings (with the unsaved-text guard). The root view takes the focus on a route change, so the keys work when no input has focus.
- Flaky test: the cause was in Perry code. A tokio worker woke the `StoreModel` reader task, which awaited the store channel. In test builds the reader now looks at the channel on an executor timer. 40 runs of the earlier flaky tests passed. Tests that open the settings pane need `allow_parking` (real requests); the new settings test has it.
- Tests: 12 new (theme, clamp and layout, assets, 6 GPUI tests for theme switch, panel open/close and tabs per session, resize limits and storage, sheets at 1280/900/600 px, settings route and Escape, Back to a removed session). `scripts/check-all.sh` passes. `ui/web/build-web.sh release` was run.

### Not done

- The appearance observer is not tested: the GPUI test window cannot change its appearance from outside the crate. The test calls `theme::apply` as the observer does.
- No check in a real browser or a real desktop window (no GUI access here). The icons and the dark theme were not seen by eye.
- The session pane still has its own header (title and buttons) below the top bar, so the title shows twice. WI-034 restyles it.
- The "+" menu lists no delegates (the protocol has none yet). The Terminal item opens a placeholder tab with a local id.

### Follow-ups

- WI-034: remove the duplicate title row of the session header, and restyle the code and inline code colors (`code_bg`, `inline_code_bg`) with the new tokens.
- WI-033: host the theme choice in the new settings view, also when no server exists.
- WI-036: fill `delegates_of` in `views/panel/mod.rs` for the "+" menu.
- WI-041: replace the local terminal ids of the "+" menu with real ones, and add `mod+j`.
- WI-032: the sidebar footer has only Settings; add the other footer actions there.

