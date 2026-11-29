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
