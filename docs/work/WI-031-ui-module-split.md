# WI-031: UI module split and interfaces (no visible change)

- Status: done
- Wave: 8
- Depends on: —
- Path: `ui/perry-ui`, `ui/desktop`, `ui/web`
- Branch: ssttevee/ui-module-split

## Goal

Split the large view files into modules and define the interfaces of the new UI, with no visible change. This is the gate for the UI work of iteration 2: after it, WI-042 and the wave 9 items edit only their own modules. See `docs/design-v2.md` section 10.1.

## Scope

- Split `views/app.rs` into `views/shell.rs` (layout and router), `views/sidebar/` (the current tree, merged views and servers list stay there until WI-032 replaces them), `views/session/` (from `views/session.rs`: transcript and prompt box in separate files), and `views/panel/` (empty frame).
- Router: an enum for the main view (`Session`, `Draft`, `Settings`) and the calls `open_session`, `open_draft(project)`, `open_settings(section)`. `Draft` is not reachable yet (no UI entry). `Settings` keeps the current behavior.
- Right panel tab model (no UI yet): tab kinds (`Files`, `File(path)`, `Delegate(session)`, `Terminal(id)`), the tab list for each session, the open and active state, and one render entry for each kind in its own file under `views/panel/` (empty now).
- Local settings store: typed keys, desktop implementation on the client cache, web implementation on `localStorage` (`web-sys`; all calls fall back to defaults on error). Keys for later items can be added in their own items.
- Keep all current tests green. Move tests with their code.

## Acceptance criteria

- No visible change (the current GPUI tests pass unchanged, apart from module paths).
- Unit tests for the tab model and the local settings store (desktop implementation with a temp dir).
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log

### Plan (codex/gpt-6.1-terra, high)

- Layout: `views/shell.rs` (PerryApp, layout, router, guard, dialogs, notices), `views/sidebar/{mod,tree,merged,servers}.rs` (one entry `render`), `views/session/{mod,transcript,prompt}.rs`, `views/panel/{mod,files,file,delegate,terminal}.rs`.
- Router: `MainView { Session(key), Draft(Option<(ServerId, ProjectId)>), Settings { target, section } }` and the calls `open_session`, `open_draft`, `open_settings`. All pass the unsaved-text guard. The existing `select` and `open_settings(target)` stay as thin wrappers for the current tests and callers.
- Panel model: `PanelTab { Files, File(String), Delegate(SessionKey), Terminal(String) }`, `SessionTabs { tabs, active, open }`, `PanelModel` with `open_tab`, `activate`, `close_tab`, `set_open`. In memory only.
- Local settings: `LocalSettingsBackend` (raw get and set), `SettingKey` with a serde value and a default, `LocalSettings` wrapper that falls back to the default on every error. The `Host` trait supplies the backend. Desktop: a `local_settings` table in `SqliteCache` with inherent methods (no change to the `Cache` trait). Web: `localStorage` through web-sys.
- Commit order: sidebar split, session split, router, panel model, client-core table, typed settings, desktop wiring, web storage, docs.
- Risks: GPUI listener ownership in the moves, the unsaved-text guard, session subscriptions on a route change.

### Review (codex/gpt-6.1-terra, high)

- P2: a waiting move (`pending_nav`) could open a view of a server that the user removed while the confirm dialog was open. Fixed: the `Lists` event drops a waiting move whose server is gone (`MainView::server`). Test added.
- P2: the new-session dialog called `select`, which skipped the unsaved-text guard (the same on `main`). Fixed: it calls `open_session`. Test added for the guard on `open_session`.
- No other findings.

### Done

- `views/app.rs` is now `views/shell.rs` (`PerryApp`, layout, dialogs, notices, router calls). `views/sidebar/` has one entry (`sidebar::render`) and the `tree`, `merged` and `servers` files. `views/session/` has `mod.rs` (pane, header, extension dialogs), `transcript.rs` and `prompt_box.rs`. `views/panel/` has `render_tab` and one empty render entry for each tab kind.
- Router: `views/router.rs` has `MainView`. `PerryApp` has `open_session`, `open_draft(project)`, `open_settings(target, section)` and `main_view`. All go through the unsaved-text guard. `select` stays as the call without a guard. `Draft` shows the empty state until WI-034. The settings section is the existing `Section`; WI-033 changes it.
- Tab model: `model/panel.rs` (`PanelTab`, `SessionTabs`, `PanelModel`). `PerryApp` owns it (`panel()`, `panel_mut()`). The shell does not render the panel, so there is no visible change. The open flag is in the model; WI-042 stores it and the width in the local settings.
- Local settings: `model/local_settings.rs` (`LocalSettingsBackend`, `SettingKey`, `LocalSettings`, `MemorySettings`). `Host::local_settings` supplies the backend (default: memory). `views::install` makes the store; `views::local_settings(cx)` reads it. Desktop: table `local_settings` in `SqliteCache` with `get_local_setting`, `set_local_setting` and `remove_local_setting` (inherent methods; the `Cache` trait and `ClientStore` are unchanged). Web: `localStorage` with the prefix `perry.setting.`; every error gives the default. No production keys yet; each item adds its own `SettingKey`.
- Tests: tab model (6), local settings (4), router and guard (1 GPUI test), SQLite table (client-core), desktop persistence in a temp dir. All earlier tests pass; only the module paths and the `open_settings` call changed.
- Checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` in `ui/`, the wasm check, and `ui/web/build-web.sh release` pass.

### Not done

- The web `localStorage` backend has no unit test (the crate has code only on wasm). It is covered by the wasm check.
- No GPUI test for the render entries of the panel (they are empty; WI-042 adds frame tests).
- `scripts/check-all.sh` was not run as a whole (no docker); the root crate `perry-client-core` has fmt, clippy and its cache test.

### Follow-ups

- WI-042: add `SettingKey` types for the theme, the panel width and the panel open state, and render the panel with `panel::render_tab`.
- WI-033: replace the settings `Section` and the `open_settings` section argument with the new navigation.
- WI-034: use `Draft` in the main view, and call `open_draft` from the "New session" button.
