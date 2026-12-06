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
| [WI-043](WI-043-ui-fixes.md) | UI fixes and session view polish | 11 | — | done |
| [WI-044](WI-044-session-state-fixes.md) | Session state fixes | 11 | — | done |
| [WI-045](WI-045-model-list.md) | Model list and model picker | 11 | — | done |
| [WI-048](WI-048-terminal-follow-ups.md) | Terminal follow-ups | 11 | — | done |
| [WI-052](WI-052-backlog-audit.md) | Backlog audit | 11 | — | done |
| [WI-046](WI-046-chats.md) | Chats (sessions without a project) | 12 | 044 | done |
| [WI-049](WI-049-settings-follow-ups.md) | Settings follow-ups | 12 | 043 | done |
| [WI-053](WI-053-runtime-follow-ups.md) | Runtime follow-ups | 12 | 044 | done |
| [WI-054](WI-054-terminal-text-input.md) | Terminal text input (IME, dead keys, order) | 12 | — | done |
| [WI-047](WI-047-side-chats-children.md) | Side chats and the children API (backend) | 13 | 044, 046 | done |
| [WI-050](WI-050-git-follow-ups.md) | Git follow-ups | 13 | 049 | done |
| [WI-051](WI-051-side-chat-children-ui.md) | Side chat tab and children tab (UI) | 14 | 047 | done |

**Iteration 4** (plan: [`docs/design-v4.md`](../design-v4.md)):

| Item | Title | Wave | Depends on | Status |
|---|---|---|---|---|
| [WI-055](WI-055-mobile-web.md) | Mobile web: scale fix and phone layout | 15 | — | done |
| [WI-056](WI-056-settings-nav-workspaces.md) | Settings navigation and workspaces | 15 | — | done |
| [WI-057](WI-057-pi-settings-backend.md) | Pi settings backend | 15 | — | done |
| [WI-060](WI-060-pi-parity-backend.md) | Pi parity backend | 15 | — | done |
| [WI-063](WI-063-side-chats-v2-backend.md) | Side chats v2 backend: context and read tool | 15 | — | done |
| [WI-067](WI-067-lan-mode.md) | LAN mode for phone tests | 15 | — | done |
| [WI-058](WI-058-pi-settings-form.md) | Pi settings form (UI) | 16 | 056, 057 | done |
| [WI-061](WI-061-pi-parity-ui.md) | Pi parity UI | 16 | 060 | done |
| [WI-066](WI-066-side-chats-merge-back.md) | Side chats v2 backend: merge back | 16 | 063 | done |
| [WI-059](WI-059-extensions.md) | Extensions and dynamic options | 17 | 057, 058, 060 | done |
| [WI-064](WI-064-fork-from-message.md) | Fork from a message | 17 | 060, 061 | done |
| [WI-065](WI-065-side-chats-v2-ui.md) | Side chats v2 UI | 17 | 061, 066 | done |
| [WI-062](WI-062-prompt-images.md) | Prompt images (UI) | 18 | 061, 065 | done |

**Iteration 5** (plan: [`docs/design-v5.md`](../design-v5.md)):

| Item | Title | Wave | Depends on | Status |
|---|---|---|---|---|
| [WI-068](WI-068-phone-shell.md) | Phone shell: keyboard, drawer drag, tabs, context menu | 19 | — | done |
| [WI-069](WI-069-terminal-phone.md) | Terminal on phones: backspace, focus, extra keys | 19 | — | done |
| [WI-070](WI-070-schema-form-inputs.md) | Schema form inputs and clearable search | 19 | — | done |
| [WI-071](WI-071-final-archive-branches-files.md) | Backend: final archive, branch list, file attachments | 19 | — | done |
| [WI-072](WI-072-thread-links-read-thread.md) | Backend: thread links, read_thread, merge back as a link | 19 | — | done |
| [WI-073](WI-073-thread-details-popover.md) | Thread details popover | 20 | 068, 071 | done |
| [WI-074](WI-074-sidebar-tree.md) | Sidebar: fixes, tree view, thread menu | 20 | 068, 071 | done |
| [WI-075](WI-075-prompt-box-v5.md) | Prompt box: popovers, links, files, branches | 20 | 070, 071, 072 | done |
| [WI-076](WI-076-transcript-v5.md) | Transcript: spacing, icons, find bar, link rows | 20 | 071, 072 | done |
| [WI-077](WI-077-markdown-preview.md) | Markdown preview for files | 20 | — | review |
| [WI-078](WI-078-sidebar-round-2.md) | Sidebar: toggle place, expand all, resize, multi-select | 21 | — | done |
| [WI-079](WI-079-panel-title-bars.md) | Right panel and title bars | 21 | — | done |
| [WI-080](WI-080-new-session-view.md) | New session view and message actions | 21 | — | done |
| [WI-081](WI-081-file-view-wrap.md) | File view word wrap | 21 | — | done |
| [WI-082](WI-082-sidebar-round-3.md) | Sidebar: menu, select mode, settled in tree, phone rows | 22 | — | done |
| [WI-083](WI-083-title-bar-more-menu.md) | Title bar More menu and panel buttons | 22 | — | done |
| [WI-084](WI-084-new-session-selectors.md) | New session view selectors as dialogs | 22 | — | done |
| [WI-085](WI-085-phone-navigation.md) | Phone navigation and long press | 22 | — | done |
| [WI-086](WI-086-sidebar-search-settled.md) | Sidebar: search obeys "Show settled" | 23 | — | done |
| [WI-087](WI-087-executor-protocol.md) | Protocol for executors and remote commands | 23 | — | done |
| [WI-088](WI-088-server-executors.md) | Server: executor registry, enrollment, connection and relay | 24 | 087 | done |
| [WI-089](WI-089-perry-executor.md) | perry-executor: enroll, connect, sync, exec, terminals | 24 | 087 | done |
| [WI-090](WI-090-home-runner-run-on.md) | Home runner: snapshots, run_on, list_runners, sync back | 24 | 087 | done |
| [WI-091](WI-091-ui-runners.md) | UI: Runners settings, run_on rows, executor terminals | 24 | 087 | done |
| [WI-092](WI-092-executor-stack-live.md) | Stack, Linux executor image, docs and live checks | 25 | 088, 089, 090, 091 | done |
| [WI-093](WI-093-executor-private-ca.md) | Executor enroll with a private CA: error cause and CA step | 26 | 092 | done |
| [WI-094](WI-094-windows-terminal-output.md) | Windows executor terminal shows no output | 26 | 092 | done |
| [WI-095](WI-095-settings-escape-delete-runner.md) | Settings: Escape closes forms; delete revoked runners | 27 | — | done |
| [WI-096](WI-096-terminal-tab-lifecycle.md) | Terminal tabs: close kills, exit closes, "+" menu groups | 27 | — | done |
| [WI-097](WI-097-panel-tabs-sync.md) | Panel tabs shared by all users of a session | 28 | 096 | done |
| [WI-098](WI-098-phone-terminal.md) | Phone terminal: width, extra prompt, keyboard focus | 27 | — | done |
| [WI-099](WI-099-touch-press-feedback.md) | Touch press feedback | 27 | — | done |
| [WI-100](WI-100-shared-terminal-size.md) | Shared terminal size and sizes in the replay | 29 | — | done |
| [WI-101](WI-101-version-license.md) | Version 0.0.1 and license files | 30 | — | done |
| [WI-102](WI-102-oci-images.md) | Multi-arch OCI images on ghcr.io | 30 | — | done |
| [WI-103](WI-103-desktop-packages.md) | Desktop packages for macOS, Windows and Linux | 30 | — | done |
| [WI-104](WI-104-executor-release-install.md) | Executor binaries and one-command install | 30 | — | review |
| [WI-105](WI-105-stack-setup-requirements.md) | Server stack setup and the requirements docs | 30 | — | done |
| [WI-106](WI-106-hosted-client-auth.md) | Server: hosted client sign-in, CORS and headless mode | 30 | — | done |
| [WI-107](WI-107-web-hosted-pwa.md) | Web client: hosted mode, many servers and PWA | 31 | 106 | done |
| [WI-108](WI-108-release-workflow-readme.md) | Release workflow, GitHub Pages and README | 32 | 102–107 | done |
| [WI-109](WI-109-settings-runners-blank.md) | Settings: blank page after Servers, then Runners | 31 | — | done |
| [WI-110](WI-110-names.md) | One name for each thing: workspace container and executor | 32 | 109 | done |
| [WI-111](WI-111-dev-workspace-image.md) | Dev workspace image, cache dirs and resource limits | 33 | — | review |
| [WI-112](WI-112-continue-after-restart.md) | Continue the turns that a restart stopped; keep the queue | 33 | — | done |
| [WI-113](WI-113-dev-registry-images.md) | Local registry, dev image builds and the build id | 34 | 111 | done |
| [WI-114](WI-114-self-update.md) | Self-update with rollback | 35 | 112, 113, 118 | done |
| [WI-115](WI-115-executor-upgrade.md) | Executor upgrade, protocol range and the cache dir | 33 | — | done |
| [WI-116](WI-116-checks-three-oses.md) | check-all on macOS and Windows, the summary and the agent instructions | 34 | 115 | done |
| [WI-117](WI-117-bootstrap.md) | Bootstrap the Perry dev workspace and the first full loop | 36 | 111–116 | todo |
| [WI-118](WI-118-continue-fixes.md) | Fixes from the live check of the continue after a restart | 34 | 112 | done |
| [WI-119](WI-119-live-view-after-recreate.md) | The open session page after a recreate | 35 | 118 | done |
| [WI-120](WI-120-gh-in-workspace.md) | The GitHub CLI in the workspace image, sign-in kept on /ws | 36 | 111 | done |
| [WI-121](WI-121-executor-service-env.md) | The environment of the executor service (`[env]`, captured PATH) | 36 | 115 | done |
| [WI-122](WI-122-update-rollout-fixes.md) | Self-update rollout: pull override images, find the "busy" idle workspace | 36 | 114 | done |
| [WI-123](WI-123-external-auth-and-proxy.md) | Use an existing OIDC provider and an existing reverse proxy | 37 | 114, 122 | done |
| [WI-124](WI-124-single-container-server.md) | Run the server as one container (config from the environment) | 38 | 123 | done |
| [WI-125](WI-125-single-container-update.md) | Self-update for a server in one container (helper container, rollback) | 39 | 114, 122, 124 | done |
| [WI-126](WI-126-flaky-app-tests.md) | Fix two flaky server tests on Linux (continue prompt, runner guards) | 39 | 112 | done |
| [WI-127](WI-127-local-update-target.md) | Self-update to a local image (no pull, tag or image name) | 40 | 114, 125 | done |
| [WI-128](WI-128-import-format.md) | Session import format perry-import-v1 (spec, schema, fixtures, validator) | 41 | – | done |
| [WI-129](WI-129-import-route.md) | Session import route and runner request (root threads) | 42 | 128 | done |
| [WI-130](WI-130-import-children.md) | Child threads in the session import | 43 | 129 | done |
| [WI-131](WI-131-mise-dev-tools.md) | Dev tools from mise.toml (check-all, doctor --dev, Linux packages) | 41 | 121 | done |
| [WI-132](WI-132-windows-ui-tests.md) | Three UI tests fail on Windows (no Tokio reactor) | 41 | 116 | done |
| [WI-133](WI-133-import-fork-attachments.md) | References to attachments in the copied part of a fork | 44 | 130 | done |
| [WI-134](WI-134-import-status-stopped.md) | An imported session does not start | 44 | 129 | done |
| [WI-135](WI-135-import-size-setting.md) | A setting for the size limit of an import | 44 | 129 | done |
| [WI-136](WI-136-large-session-entries.md) | The history of a large session does not load | 45 | 134 | done |
| [WI-137](WI-137-lazy-history.md) | Load the history of a session lazily | 45 | 136 | done |
| [WI-138](WI-138-terminal-resize-order.md) | A terminal test fails at times (a resize before its output) | 45 | – | done |
| [WI-139](WI-139-model-providers-page.md) | A settings page for model providers (custom endpoints) | 45 | – | review |
| [WI-140](WI-140-provider-without-key.md) | A provider without a key has no models in pi | 45 | 139 | done |
| [WI-141](WI-141-discover-models.md) | Discover the models of a custom provider | 46 | 140 | done |
| [WI-142](WI-142-discovered-model-metadata.md) | Metadata of discovered models from the pi catalog | 46 | 141 | done |
| [WI-143](WI-143-workspace-links-server.md) | Workspace links: server, runner and tools | 47 | – | done |
| [WI-144](WI-144-workspace-links-ui.md) | Workspace links: settings page and message label | 47 | – | done |
| [WI-145](WI-145-sqlite-lock-contention.md) | "database is locked" during a large import | 47 | – | done |
| [WI-146](WI-146-linked-read-search.md) | Read and search across linked workspaces | 47 | 143 | done |
| [WI-147](WI-147-cross-workspace-thread-links.md) | Thread links across workspaces: server and tools | 48 | 146 | done |
| [WI-148](WI-148-cross-workspace-link-picker.md) | Thread links across workspaces: link picker and chips | 48 | – | done |
| [WI-149](WI-149-env-settings-server.md) | Environment settings: server, runner and executor | 48 | 140 | done |
| [WI-150](WI-150-env-settings-ui.md) | Environment settings: settings pages | 48 | – | done |
| [WI-151](WI-151-own-workspace-read.md) | read_thread reads and searches all sessions of the own workspace | 48 | 146, 147 | done |
| [WI-152](WI-152-flaky-manage-servers-test.md) | The UI test of the manage servers groups fails at times | 48 | – | done |
| [WI-153](WI-153-import-replace.md) | Import replace mode for threads that did not change | 49 | – | done |
| [WI-154](WI-154-linked-file-reads.md) | read_thread reads and searches files in linked workspaces | 50 | 146, 151 | done |
| [WI-155](WI-155-linked-new-session.md) | message_session starts a new session in a linked workspace | 50 | 143 | done |
| [WI-156](WI-156-private-sessions-server.md) | Private sessions: server | 51 | – | done |
| [WI-157](WI-157-private-sessions-ui.md) | Private sessions: clients | 51 | 156 (API contract) | review |
| [WI-158](WI-158-agent-action-core.md) | Agent action core: user, levels, confirmation, record | 52 | 156 | done |
| [WI-159](WI-159-perry-session-tool.md) | The perry_session tool | 53 | 158 | done |
| [WI-160](WI-160-perry-config-tool.md) | The perry_config tool | 53 | 158 | done |
| [WI-161](WI-161-perry-schedule-tool.md) | The perry_schedule tool | 53 | 158 | done |
| [WI-162](WI-162-config-tool-discovery-providers.md) | perry_config manages the discovery providers | 54 | 160 | done |
| [WI-163](WI-163-workspace-data-host-dir.md) | Workspace data on a host folder | 55 | – | done |
| [WI-164](WI-164-ssh-keys-server.md) | SSH keys: server, runner, agents and the passphrase dialog | 55 | 158 | done |
| [WI-165](WI-165-ssh-keys-ui.md) | SSH keys: clients and the password dialog | 56 | 164 (API contract) | review |
| [WI-166](WI-166-dotfiles-server.md) | Dotfiles: server, runner and git author | 55 | – | done |
| [WI-167](WI-167-dotfiles-ui.md) | Dotfiles: clients | 56 | 166 (API contract) | review |
| [WI-168](WI-168-config-tool-keys-dotfiles.md) | perry_config: SSH keys and dotfiles | 57 | 164, 166 | done |
| [WI-169](WI-169-safe-workspace-image-change.md) | A workspace image change must not take the workspace down | 58 | – | in-progress |
| [WI-170](WI-170-workspace-docker-data-folder.md) | The Docker data of a workspace in the data folder | – | – | todo |
| [WI-171](WI-171-ssh-sign-wrapper.md) | Commit signing with a locked SSH key | – | – | todo |
| [WI-172](WI-172-load-workspace-images.md) | Load images built in a workspace into the Docker of the host | 59 | – | done |

## Backlog (not yet in a wave)

- Image build: install `gh` from a release file with a checksum, not from the apt repository, which keeps only the newest version (found 2026-12-04 when 2.106.0 went away).
- Install docs: a host template (for example on a NAS) keeps the image tag of the first install, while the self-update changes the container. Document that the template must follow the running tag, or a later "apply" in the host UI goes back to an old image.
- Dev image updates: `image_override` pins a tag, so each server update needs a matching `perry-workspace-dev` build on the host. Consider a dev image tag that follows the server version, or a build of the dev image by the update.
- Loading a large image on a host with little Docker space fails: `docker load` unpacks the whole archive first. A build on the host (remote daemon) writes only the new layers. Document it next to the dev image.

These come from the follow-ups of done items. The orchestrator makes them work items when needed. WI-052 checked each entry against the code on 2026-11-29. The entries that the code already did are in the Log of WI-052. "Plan" means that `docs/design-v3.md` section 7 plans the entry.

- Flaky UI tests under load (2026-11-30): `views::settings::tests::manage_servers_keeps_the_workspace_and_instance_groups` and `parity_tests::alt_enter_steers_and_clear_brings_the_queue_back` fail now and then in a full run and pass alone. The server test of the terminal rate limit failed once too.
- Protocol: a pending `remove_session` when an archive happens while the runner is down (WI-021, WI-024).
- Auth: PKCE between the desktop app and the server for the loopback code (`code_challenge`, `code_verifier`). The server to OIDC provider step uses PKCE already (WI-011).
- Auth: an API to list and revoke tokens, `cli` tokens, and a timer that calls `delete_expired_api_tokens` (WI-011).
- Storage: key rotation for `secrets_key`. More list pagination: only the session list has a limit (WI-009).
- Proxy: end proxy sessions on logout; start a stopped workspace from a proxy request (WI-019). A removed member already loses access, because each request checks access.
- Secrets: a global secrets API (admin only); SSH deploy keys; a retry timer or a stored "pending" flag for config sync; an admin report for a secret that cannot be decrypted; show secret names in archived workspaces (WI-018, WI-022). Git credentials for pi sessions: done in WI-050 (terminals still lack them).
- Scheduler: `GitOp::Checkout` and `fixed_branch` runs (done in WI-050; the checkout guard is not atomic with a user prompt); an async reply for "run now" with `overlap = queue` (WI-016).
- Pi: check the `get_entries` answer shape against a real pi 1.7.0. Only the fake pi answers it now (WI-010, WI-021).
- API and UI: worktree status (ahead, behind, changed files) through the REST API (plan: WI-044); a model list endpoint (plan: WI-045); sender names on user messages (plan: WI-043); prompt images in the UI (the API has `images`); selectable tool output; clickable links in markdown (plan: WI-043); Escape and focus order in dialogs, now only in Settings (plan: WI-043) (WI-015).
- Runtime: one shared lifecycle lock for `WorkspaceRuntime` and the pool; barrier tests for the delete race (WI-023). Rebuild the activity guards after a runner reconnect; make the six-hour guard cap a `[docker]` setting (plan: WI-053); a check or admin API for image drift of running runners (WI-025).
- Stack: pin base images by digest; test on amd64 and native Linux (non-root server with `group_add` for the socket); a login rate limit at the proxy; a live e2e with a real model key (`PERRY_E2E_MODEL_KEY`); run `deploy/e2e.sh` in CI (there is no CI config yet) (WI-020).
- Settings: a user lookup API for "add member"; conditional writes (revision or ETag) for config files and schedules; use the `schedule_run` WebSocket event in the client store; masked secret input (plan: WI-049) (WI-022).
- Sessions: save the session epoch in the client cache; let the UI fixture answer a foreign epoch with `gap` (it uses one fixed epoch now) (WI-024).
- Iteration 2 (WI-030 to WI-042):
  - Delegates: a `delegate_count` on `Session` (or a counts call), so the sidebar card is right after a restart; check with a real model that a prompt to a running delegate joins the first run (blocked: the containers could not reach the local model host after an OrbStack restart). Plan for the hidden Archive and settle keys and the parent link: WI-043 (WI-035, WI-036).
  - Terminals: a rate limit for input and a limit of terminals for each session; mouse reporting, bold and italic faces and joined box-drawing lines in the view; the rebuild of the server terminal list after a server restart; the first lost click on the "+" menu. Plan: WI-048 (WI-039, WI-040, WI-041). IME preview is not in the plan.
  - Files: a component-wise `openat` walk to close the symlink race between the path check and the open. Plan: WI-053 (WI-037).
  - Marks: a version on `SessionMarks`. Plan: WI-044 (WI-030).
  - Settings: rebuild the rows of Members, Projects, Schedules, Config files and Secrets with the settings row layout (plan: WI-049); web sign-out needs a host call (WI-033).
  - Session view: sender names and local time in the hover row (plan: WI-043); repeated provider errors could fold into one row (plan: WI-043) (WI-034).
  - Tests: the real-PTY runner tests `echo_and_exit_code` and `close_remove_session_and_unsubscribe` failed once each under load (plan: WI-048); the BuildKit cache mounts of the Dockerfiles need per-branch ids (plan: WI-053).
- Runner image drift (found in the WI-053 browser check, 2026-11-29): with two open terminals that no client watched (recovered from the runner after a server restart) and no running session, the image check still found the runner busy and kept the old image (`runner_busy` in `app/pool.rs`: likely a terminal guard of a recovered terminal). Decide whether open shells without a watcher block the replacement (they end with the container), and make the reason visible in the log.
- Settings (found in the WI-056 browser check): App > Servers shows "Sign in" for a connected server; at phone width the settings pane header repeats "Settings".
- Side chats (found in the WI-051 browser check): titles, the "+" menu separator and "idle". Plan: WI-063, WI-065.
