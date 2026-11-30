# WI-095: Settings: Escape closes forms; delete revoked runners

- Status: in-progress
- Wave: 27
- Depends on: —
- Path: `ui/perry-ui/src/views/settings/`, `crates/perry-server` (executor API and DB), `crates/perry-client-core`
- Branch: ssttevee/settings-runner-delete-escape

## Goal

See `docs/design-v6.md` section 11.1.

## Scope

- Escape in Settings closes the open form or dialog first (Add runner, Edit runner, and the other inline forms and confirms in Settings). It closes Settings only when nothing is open. Check all settings pages, not only Runners.
- Server: an endpoint that deletes a revoked executor record forever (choose the route in the plan, for example `DELETE /api/v1/executors/{id}?purge=true` or `POST /executors/{id}/delete`). It refuses an executor that is not revoked (409). Rows that point to the executor (terminals, enrollments, workspace access) must not break: keep the stored name where the UI shows it.
- UI: a revoked runner row has "Delete" with a confirm. After the delete the row goes away.

## Acceptance criteria

- GPUI tests for Escape on the Runners forms and on one other settings form.
- Server tests for the delete (revoked: 204; not revoked: 409; unknown: 404; not admin: 403).
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
