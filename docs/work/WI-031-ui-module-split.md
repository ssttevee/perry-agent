# WI-031: UI module split and interfaces (no visible change)

- Status: in-progress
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
