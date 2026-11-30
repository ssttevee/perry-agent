# WI-095: Settings: Escape closes forms; delete revoked runners

- Status: done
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

What I did:

- Escape: `SettingsPane::dismiss` closes the open form or confirm of the page that shows. `close_overlay` in `views/shell.rs` calls it before it closes Settings. Each page has a `dismiss` method: Runners (delete confirm, revoke confirm, edit form, add form), Members, Projects, Secrets, Servers (remove confirm, rename), Schedules (delete confirm, form), Config (delete confirm, "unsaved" question) and the General page (rename, archive and recreate confirms). One Escape closes one level. The unsaved-text guard did not change.
- Server: `POST /api/v1/executors/{id}/delete` (admin only). It gives 204 for a revoked runner, 409 for a live one, 404 for an unknown one and 403 for a non-admin. The DB check and delete run in one transaction. The transaction also removes the `executor_checkouts` rows of the runner. A revoked runner cannot confirm them. Enrollment rows stay. No migration: no table has a foreign key to `executors`, and terminals keep `executor_name` in memory.
- Client: `Api::delete_executor` and `ClientStore::delete_executor` (loads the admin list again).
- UI: a revoked row has "Delete", then "Confirm delete" and "Cancel". The fixture got the same route.
- Review fix: a late answer of a runner save or revoke closes only the form of the same runner.
- Tests: server (`a_revoked_runner_can_be_deleted_for_ever`, a DB test), client-core, and GPUI tests for Escape on the Add form, the Edit form with its confirm, a schedule form, and the delete.

What I did not do:

- No Escape handling for the dirty config editor, the Pi settings forms or the Extensions page. They have no inline form or confirm, and the unsaved-text guard covers them.
- I did not change `docs/design-v6.md`.
- `cargo test -p perry-server` as a whole does not compile with a single `-p` call (`SessionId::new` in `tests/links.rs` needs a feature that `check-all.sh` enables). This is an old problem.

The orchestrator must check in the browser or the desktop app:

- Settings > Instance > Runners: press "Add runner", then Escape. The form closes and Settings stays. A second Escape closes Settings.
- Open "Edit" on a runner, press "Revoke", then Escape: the confirm goes first, then the form.
- Revoke a runner. Its row shows "Delete". "Delete" changes to "Confirm delete" and "Cancel". Escape cancels. "Confirm delete" removes the row, and a reload does not bring it back.
- Open a schedule form or a server rename, and check Escape.
- A terminal or `run_on` row of the deleted runner still shows its runner name.

### Orchestrator check (2026-11-30)

- Chrome, desktop, after the redeploy of `main`: "Add runner" then Escape closes only the form, and Settings stays. On the revoked runner `ca-check` (the WI-093 test runner), Delete shows "Confirm delete" and "Cancel"; Escape cancels; "Confirm delete" removes the row, and a reload does not bring it back. I did not delete the revoked `mac` of the user.

## Follow-ups

- The `checkout_remove` messages for a deleted runner are lost. If the machine of the runner comes back, a user must remove its old checkouts by hand.
