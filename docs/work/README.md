# Work items

Each work item is one file `WI-NNN-<slug>.md`. A work item has a status, a wave, dependencies, scope and acceptance criteria.

Status values: `todo`, `in-progress`, `review`, `done`, `blocked`.

Items in the same wave can run in parallel. An item starts when all its dependencies are `done`.

## Process for each item

1. Read `AGENTS.md`, `docs/design.md` and the item file.
2. Get a plan review from the planner model before you write code.
3. Implement the item. Commit often.
4. Get a code review from the reviewer model. Fix the findings.
5. Update the item file (status, log, follow-ups) and commit it.

## Index

| ID | Title | Wave | Depends on | Status |
|---|---|---|---|---|
| [WI-001](WI-001-workspace-scaffold.md) | Cargo workspace scaffold | 0 | – | done |
| [WI-002](WI-002-protocol-v0.md) | Protocol types v0 | 1 | 001 | done |
| [WI-003](WI-003-runner-pi-backend.md) | Runner: pi backend and event buffer | 1 | 001 | done |
| [WI-004](WI-004-git-worktrees.md) | Git worktree library | 1 | 001 | done |
| [WI-005](WI-005-config-layers.md) | Config layer generator | 1 | 001 | done |
| [WI-006](WI-006-scheduler-core.md) | Scheduler core | 1 | 001 | done |
| [WI-007](WI-007-runner-image.md) | Runner container image (DinD) | 1 | 001 | done |
| [WI-008](WI-008-gpui-web-spike.md) | GPUI web spike | 1 | 001 | done (human checks open) |
| [WI-009](WI-009-server-storage.md) | Server SQLite storage | 1 | 001 | done |
| [WI-010](WI-010-server-api.md) | Server REST API and client WebSocket | 2 | 002, 009 | done |
| [WI-011](WI-011-oidc-auth.md) | OIDC auth and API tokens | 2 | 009 | done |
| [WI-012](WI-012-runner-daemon.md) | Runner daemon and runner protocol | 2 | 002, 003, 004, 005 | done |
| [WI-013](WI-013-workspace-lifecycle.md) | Workspace container lifecycle | 2 | 007, 009 | done |
| [WI-014](WI-014-client-core.md) | Client core (many servers, cache) | 2 | 002 | done |
| [WI-015](WI-015-desktop-ui.md) | Desktop UI | 3 | 008, 014 | done (human checks open) |
| [WI-016](WI-016-scheduler-integration.md) | Scheduler in the server | 3 | 006, 010, 012 | done |
| [WI-017](WI-017-web-app.md) | Web app build (gate: WI-008 human checks) | 3 | 008, 015 | done |
| [WI-018](WI-018-config-secrets-api.md) | Config layer and secrets API | 3 | 005, 010, 012 | done |
| [WI-019](WI-019-port-proxy.md) | Workspace port proxy | 3 | 010, 013 | done |
| [WI-020](WI-020-e2e-stack.md) | End-to-end stack with Authelia | 4 | 021, 023 | done |
| [WI-021](WI-021-server-wiring.md) | Server wiring | 3 | 010, 011, 012, 013 | done |
| [WI-022](WI-022-settings-ui.md) | Settings UI | 4 | 015, 016, 018 | done (human checks open) |
| [WI-023](WI-023-app-integration.md) | App integration of proxy, scheduler and config push | 4 | 016, 018, 019, 021 | done |
| [WI-024](WI-024-protocol-epoch.md) | Session epoch and protocol gaps | 4 | 023 | done |
| [WI-025](WI-025-deploy-fixes.md) | Server fixes for home-lab deployment | 5 | 020, 024 | done |
| [WI-026](WI-026-desktop-gui-fixes.md) | Desktop GUI fixes from the agent GUI checks | 6 | 022, 023 | done |
| [WI-027](WI-027-worktree-empty-repo.md) | Worktree sessions in an empty repository | 6 | 011, 016 | done |
| [WI-028](WI-028-project-first-commit-repair.md) | Repair projects without a first commit | 7 | 027 | done |
| [WI-029](WI-029-web-polish.md) | Web polish from the WI-017 follow-ups | 7 | 017 | done |

**Iteration 2** (plan: [`docs/design-v2.md`](../design-v2.md)):

| Item | Title | Wave | Depends on | Status |
|---|---|---|---|---|
| [WI-030](WI-030-session-marks.md) | Session marks (settle and seen) | 8 | — | done |
| [WI-031](WI-031-ui-module-split.md) | UI module split and interfaces | 8 | — | done |
| [WI-035](WI-035-delegates-backend.md) | Delegates: extension, runner, server | 8 | — | done |
| [WI-037](WI-037-files-api.md) | Files API: runner and server | 8 | — | done |
| [WI-039](WI-039-terminal-backend.md) | Terminal backend: runner PTY and relay | 8 | — | done |
| [WI-040](WI-040-libghostty-terminal-view.md) | libghostty terminal view (spike and gate) | 8 | — | done |
| [WI-042](WI-042-ui-shell-v2.md) | UI shell v2: theme, icons, layout, right panel frame | 8b | 031 | done |
| [WI-032](WI-032-sidebar-mailbox.md) | Sidebar mailbox and workspace switcher | 9 | 030, 042 | done |
| [WI-033](WI-033-settings-view.md) | Settings view | 9 | 042 | done |
| [WI-034](WI-034-transcript-prompt.md) | Transcript, prompt box and draft session | 9 | 042 | done |
| [WI-038](WI-038-files-tab.md) | Files tab | 9 | 037, 042 | done |
| [WI-041](WI-041-terminal-tab.md) | Terminal tab | 9 | 039, 040, 042 | done |
| [WI-036](WI-036-delegates-ui.md) | Delegates tab and transcript rows | 10 | 032, 034, 035 | done |

**Iteration 3** (plan: [`docs/design-v3.md`](../design-v3.md)):

| Item | Title | Wave | Depends on | Status |
|---|---|---|---|---|
| [WI-043](WI-043-ui-fixes.md) | UI fixes and session view polish | 11 | — | todo |
| [WI-044](WI-044-session-state-fixes.md) | Session state fixes | 11 | — | todo |
| [WI-045](WI-045-model-list.md) | Model list and model picker | 11 | — | in-progress |
| [WI-048](WI-048-terminal-follow-ups.md) | Terminal follow-ups | 11 | — | todo |
| [WI-052](WI-052-backlog-audit.md) | Backlog audit | 11 | — | todo |
| [WI-046](WI-046-chats.md) | Chats (sessions without a project) | 12 | 044 | todo |
| [WI-049](WI-049-settings-follow-ups.md) | Settings follow-ups | 12 | 043 | todo |
| [WI-053](WI-053-runtime-follow-ups.md) | Runtime follow-ups | 12 | 044 | todo |
| [WI-047](WI-047-side-chats-children.md) | Side chats and the children API (backend) | 13 | 044, 046 | todo |
| [WI-050](WI-050-git-follow-ups.md) | Git follow-ups | 13 | 049 | todo |
| [WI-051](WI-051-side-chat-children-ui.md) | Side chat tab and children tab (UI) | 14 | 047 | todo |

## Backlog (not yet in a wave)

These come from the follow-ups of done items. The orchestrator makes them work items when needed.

- Protocol: add `last_seq` to `EntriesResponse`, a runner `epoch` to session events, and resend pending UI requests after a client reconnects (WI-014).
- Protocol: document the response of `POST /projects/{p}/sessions` (WI-014).
- Auth: PKCE between the desktop app and the server for the loopback code (`code_challenge`, `code_verifier`) (WI-011).
- Auth: API to list and revoke tokens, `cli` tokens, and a clean-up timer for expired tokens (WI-011).
- Storage: key rotation for `secrets_key`. More list pagination (WI-009).
- Proxy: end proxy sessions on logout and on member removal; start a stopped workspace from a proxy request. (The login redirect is done in WI-025.) (WI-019)
- Secrets: a global secrets API (admin only); git credentials for git that pi sessions run (`GIT_CONFIG_*` env); SSH deploy keys; a retry timer or stored "pending" flag for config sync; an admin report for a secret that cannot be decrypted (WI-018).
- Scheduler: `GitOp::Checkout` so that `fixed_branch` runs work; optimistic locking for schedule `PATCH`; an async reply for "run now" with `overlap = queue` (WI-016).
- Protocol: `remove_session`, `last_seq` on `session_started`, a runner epoch (after a runner restart `seq` starts at 1 again and clients with a higher `seq` drop new events), and a gap message to subscribers (WI-021). The runner epoch is important for correct clients.
- Pi: check the `get_entries` answer shape against a real pi 1.7.0 (WI-010, WI-021).
- API and UI: worktree status (ahead, behind, changed files) through the API; a model list endpoint; sender names on user messages; prompt images; selectable tool output; clickable links; Escape and focus order in dialogs (WI-015).
- Runtime: an `ActivityGuard` for running sessions, so that the idle stop does not stop a runner during a quiet long tool call (idle stop is off by default); one shared lifecycle lock for `WorkspaceRuntime` and the pool; barrier tests for the delete race (WI-023).
- Stack: pin base images by digest; test on amd64 and native Linux (non-root server with `group_add` for the socket); a login rate limit at the proxy; a live e2e with a real model key (`PERRY_E2E_MODEL_KEY`); run `deploy/e2e.sh` in CI (WI-020).
- Settings: a user lookup API for "add member"; conditional writes (revision or ETag) for config files and schedules; use the `schedule_run` WebSocket event in the client store; masked secret input; show secret names in archived workspaces (WI-022).
- Sessions: store a pending `remove_session` when an archive happens while the runner is down; save the session epoch in the client cache; let the UI fixture answer a foreign epoch with `gap` (WI-024).
- Runtime: rebuild the session activity guards after a runner reconnect; make the six-hour guard cap a `[docker]` setting; a check or admin API for image drift of running runners (WI-025).
- Iteration 2 (WI-030 to WI-042), from the follow-ups and the browser check on the local stack (2026-11-29):
  - Delegates: a `delegate_count` on `Session` (or a counts call), so the sidebar card is right after a restart; hide Archive and the settle keys in the main view of a delegate and link back to the parent; check with a real model that a prompt to a running delegate joins the first run (blocked: the containers could not reach the local model host after an OrbStack restart) (WI-035, WI-036).
  - Terminals: rebuild the server terminal list after a server restart (`terminal_list` from the runner); a rate limit for input and a limit of terminals for each session; mouse reporting, IME preview, bold and italic faces and joined box-drawing lines in the view; the first click on the "+" menu over a focused terminal was lost once (WI-039, WI-040, WI-041).
  - Files: a component-wise `openat` walk to close the symlink race between the path check and the open (WI-037).
  - Marks: a version on `SessionMarks`, so a queued event cannot overwrite newer loaded marks (WI-030).
  - Settings: rebuild the rows of Members, Projects, Schedules, Config files and Secrets with the settings row layout; web sign-out needs a host call (WI-033).
  - Session view: a model list API for the model picker; sender names and local time in the hover row; repeated provider errors could fold into one row (WI-034).
  - Tests: the real-PTY runner tests `echo_and_exit_code` and `close_remove_session_and_unsubscribe` failed once each under load; the BuildKit cache mounts of the Dockerfiles need per-branch ids (or a prune) when images of many branches build on one host.
