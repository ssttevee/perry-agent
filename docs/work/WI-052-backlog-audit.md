# WI-052: Backlog audit

- Status: done
- Wave: 11
- Depends on: —
- Path: `docs/work/README.md`
- Branch: `ssttevee/audit-work-backlog`

## Goal

The backlog in `docs/work/README.md` has entries that later items already did (for example the epochs, `last_seq`, gaps and `remove_session` of WI-024). Check each entry against the code and the work item logs, and keep only real gaps.

## Scope

- For each backlog entry and sub-entry: find the code or the work item that did it, or confirm the gap. Mark done entries with the item that did them, or remove them. Keep open entries, with a short note where the plan of iteration 3 covers them (`docs/design-v3.md` section 7).
- Docs only. No code change.

## Acceptance criteria

- Each remaining backlog entry is a real gap; each removed entry names the item or the code that did it (in this item's Log).

## Log

Audit date: 2026-11-29. I read the code and the Logs only. I ran no build.

### Entries removed (done)

- Protocol: `last_seq` on `EntriesResponse`: done by WI-024 (`crates/perry-protocol/src/rest.rs:272`).
- Protocol: a runner `epoch` on session events: done by WI-024 (`epoch` fields in `crates/perry-protocol/src/client_ws.rs` and `runner.rs`; the README documents them).
- Protocol: resend of pending UI requests after a reconnect: done by WI-024 (the hub stores the full request and sends it with a subscription, `crates/perry-server/src/api/hub.rs:137`, `claim_pending_ui`, `restore_pending_ui`).
- Protocol: the response of `POST /projects/{p}/sessions`: documented by WI-024 (`crates/perry-protocol/README.md:81`, `CreateSessionResponse`).
- Protocol: `remove_session`: done by WI-024 (`crates/perry-protocol/src/runner.rs:79`; the server calls it on archive and delete).
- Protocol: `last_seq` on `session_started`, the runner epoch, and the gap message to subscribers: done by WI-024 (`ServerMsg::Gap` at `crates/perry-protocol/src/client_ws.rs:107`).
- Runtime: an `ActivityGuard` for running sessions: done by WI-025 (`SessionGuards` in `crates/perry-server/src/app/pool.rs:271`).
- Proxy: a login redirect for the grant route: done by WI-025 (already noted in its Log).
- Pi session tracking and `get_entries` shape in the fake pi: the fake answers the agreed shape (`crates/perry-server/src/api/fake.rs:320`). The real-pi check stays open.

### Entries cut down (part done)

- Auth: PKCE. The server to OIDC provider step is done (`crates/perry-server/src/auth/oidc.rs:112`). The loopback step between app and server stays open.
- Proxy: the access check runs on each request, so a removed member gets 404 (`crates/perry-server/src/proxy/service.rs:248`, test `access_is_checked_on_each_request`). The end of proxy sessions on logout stays open.
- Secrets: the runner writes the git credential file, and the runner git operations use it (`crates/perry-runner/src/daemon/secret_ops.rs`, `daemon/mod.rs:112`, WI-018). The pi process gets no git environment (`env_hook` only serves delegates, `daemon/conn.rs:610`). This stays open (plan: WI-050).
- Runtime: the admin `recreate` call and the stopped-runner image check are done by WI-025. The drift check for running runners stays open.
- Settings: Escape goes back in the Settings view only (`ui/perry-ui/src/views/settings/tests.rs:937`). Dialogs stay open.
- API and UI: text selection works for paragraphs, code and user messages (WI-034, `ui/perry-ui/src/model/selection.rs`). Tool output stays open.
- Worktree status: the runner has `GitOp::Status` and `WorktreeStatus` (`crates/perry-protocol/src/runner.rs:402`), but no REST call. This stays open (plan: WI-044).

### Entries kept (real gaps, checked in the code)

- No token list or revoke API (`revoke_token` is used by logout only, `crates/perry-server/src/auth/routes.rs:243`) and no timer for `delete_expired_api_tokens` (`crates/perry-server/src/db/users.rs:190`).
- No key rotation. Only the session list has a limit (`sessions.rs:30`).
- The proxy answers 503 for a stopped workspace (`proxy/service.rs:260`).
- `fixed_branch` schedules fail (`crates/perry-server/src/scheduler/launcher.rs:106`). No `If-Match` in `api/schedules.rs`.
- No model list route. No sender name in the protocol (only `user_id`, `rest.rs:131`). Links only styled (`model/markdown.rs`). No prompt images in the UI.
- No lifecycle lock shared with the runtime (`docker/runtime.rs:180` has its own locks). No barrier tests.
- Dockerfiles use tags, no digest (`docker/*/Dockerfile`), and the cache mounts have no `id=`. No `.github` folder, so no CI.
- The UI fixture uses one fixed epoch (`ui/fixture/src/lib.rs:29`). It ignores the epoch of `resync` and chooses replay or gap from `last_seq` only (`:949`). It does not answer a foreign epoch with `gap`. The fixture compiles now, so only this part stays open.
- The client ignores `schedule_run` (`crates/perry-client-core/src/actor.rs:770`). No user lookup route. No masked secret input. `cache.rs` has no epoch.
- No `delegate_count`, no `terminal_list`, no `version` on `SessionMarks` (`crates/perry-protocol/src/model.rs:207`), no `openat` walk, no terminal rate limit.

### Not done

- I did not check the UI behaviour in a running app. The audit reads the code only.
- I did not check that the two real-PTY tests are still unstable.

## Follow-ups

- Review (codex gpt-6.1-terra): it found that the fixture entry was not done. I put it back in the backlog.

- Design section 7 plans most kept gaps. The ones outside the plan: PKCE, token API, proxy logout, `get_entries` against a real pi, Docker digests, CI, tool output selection, prompt images in the UI, `delegate_count`, drift check for running runners, a shared lifecycle lock.
