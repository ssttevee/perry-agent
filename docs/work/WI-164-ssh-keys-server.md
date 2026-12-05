# WI-164: SSH keys: server, runner, agents and the passphrase dialog

- Status: done
- Wave: 55
- Depends on: 158
- Path: `crates/perry-server` (keys, routes, the config push, the password dialog), `crates/perry-protocol`, `crates/perry-runner` (ssh-agents, `SSH_AUTH_SOCK`, the askpass helper), `docker/runner/Dockerfile` (ssh client, known hosts), `docs/design.md`
- Branch: `ssttevee/ssh-keys-server`

## Goal

Implement section 3 (without 3.4) of `docs/design-v11.md`: generate and import SSH keys at the instance, workspace and user levels, give them to the sessions through ssh-agents, and unlock a key with a passphrase through a dialog in the app.

## Scope

1. Storage and routes: list, generate, import, delete for each level, with the rights of the secrets of each level. The private key never goes back to a client.
2. The push to the runner (as the secrets), and the agents of section 3.2 (one for the workspace, one for each private session with user keys).
3. The passphrase dialog of section 3.3 with the server-made `ui_request` of WI-158 and a `password` flag (additive; the protocol of the dialog and the client field are your contract for WI-165, so write them in `docs/design-v11.md` section 3.3).
4. The known hosts default in the image.
5. Tests: generate, import (with and without passphrase, a bad format), the levels, a shared session without user keys, a private session with them, the unlock (right user, wrong user, wrong passphrase, timeout), the TTL, no passphrase in logs.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

Done:

- Protocol: `ServerToRunner::SetSshKeys` and `SetSessionSshKeys`, `RunnerRequest::SshUnlock`, `RunnerResponse::SshUnlockAnswer`, the types `RunnerSshKey`, `SshKeyInfo`, `GenerateSshKeyRequest` and `ImportSshKeyRequest` (all additive, wire test, `Debug` hides keys and passphrases).
- Server: migration `0164_ssh_keys.sql` (table `ssh_keys`; the private key is the secret `ssh.<name>`; one transaction writes both), `db/ssh_keys.rs`, `ssh_keys.rs` (generate and import with the `ssh-key` crate 0.6, key sets, push, take-back), `api/ssh_keys.rs` (the 12 routes of `docs/design-v11.md` section 3.1.1), `api/ssh_unlock.rs` (the unlock), the password dialog in `confirm.rs` (`ask_password`, `answer_text`), the text answer in `POST /sessions/{s}/ui-response`, the setting `api.ssh_unlock_ttl_secs`, and the take-back when a private session becomes shared.
- Runner: `ssh.rs` (agents, slot files, the helper socket, the grant, `perry-runner ssh-askpass`), `SSH_AUTH_SOCK` and the other variables for pi processes (also forks) and terminals, `PERRY_SSH_ROOT`.
- Image: `ssh_known_hosts` (checked at build time against the published fingerprints), `ssh_config.d/50-perry.conf` (the 16 key slots), `PERRY_SSH_DIR` default.
- Docs: `docs/design-v11.md` section 3 is the contract for WI-165 (routes, shapes, the `password` flag, the answer), and `docs/design.md` (secret name `ssh.`, runner messages).
- Tests: 23 server tests (`api/ssh_tests.rs`), 17 runner tests with the real `ssh-agent`, `ssh-add`, `ssh-keygen` and helper (`tests/ssh_agents.rs`, skipped with a message when a program is missing), 4 unit tests in `ssh.rs`, 1 wire test.

Decisions:

- SSH_ASKPASS with a runner-mediated unlock. Reason: ssh calls the helper only for a key file that it must read, never for a key that is only in the agent, and `ssh-add -c` cannot load a locked key. So a locked key is a slot file, the system `ssh_config` lists 16 slots, and the runner checks the passphrase with `ssh-add -t <ttl>` and a one-use grant. See design-v11 section 3.3.
- Table `ssh_keys` and not a second secret row, so the metadata is readable without a decrypt. Names that start with `ssh.` are hidden in the secret routes.
- User keys go to the runner in their own message for each private session (not in `sync_config`), before each start and after each change. The runner keeps the unlock when a key stays in the list.
- A terminal asks for a passphrase on its own terminal (no `SSH_ASKPASS_REQUIRE`). Only a process without a terminal (pi) uses the dialog.
- The server never replaces a key: a second key with the same name gives 409.

Codex:

- Plan (gpt-6.1-terra, high): the unlock must be runner-mediated; the same-user container cannot enforce the separation of sessions (now in design-v11 3.2 as a limit); a late send of keys can undo a take-back; a private session needs a take-back before it becomes shared.
- Review (same model, focus on leaks and separation): no leak found. Five findings, all fixed with tests: a late send of keys could give keys to a session that just became shared (a per-session lock now covers the send and the change); a failed delete push could leave an agent with a deleted key (the session is marked as not synced and the take-back runs anyway); a failed `ssh-add -d` was ignored (it is an error now, and the next change tries again); an unlock could load a key after its removal (checked after `ssh-add`); stale agents were not stopped on macOS and a restarted agent had no pid file.

Checks: `scripts/check-all.sh` on macOS passed (all 10 steps ok, `CARGO_PROFILE_*_DEBUG=0`). Linux and Windows not run, as the task said.

Not done / not tested:

- No test with a real ssh server: the unlock is tested with `ssh-keygen -y` and `ssh-add`, which use the same prompt code as ssh. The `IdentityFile ${PERRY_SSH_DIR}/slotN` lines of the image are not run in a container. WI-165 or the orchestrator should check one `git ls-remote` over SSH in a built image.
- The Docker image was not built here.
- The git operations of the runner itself (for example the clone of a project with an SSH URL) do not use the agent.
- `unlock_ttl` is one setting for the instance. No setting for each workspace.

### Orchestrator checks after the merge

- `main` at `346c5e32`: `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch. A real `git ls-remote` over SSH in a built image is still open.

- Orchestrator: the image pin `GH_VERSION` went from 2.106.0 to 2.106.1, because the gh apt repository keeps only the newest version. Follow-up: install `gh` from a release file with a checksum, so an upstream release cannot stop the build.

## Follow-ups

- WI-165: the clients. Use the routes of design-v11 3.1.1 and the `password` flag and the answer of 3.3.
- A runner that clears the session agents when it loses its server for a long time (now a stale agent stays until the session is shared, the runner restarts or the container restarts).
- The agent of the runner itself (project clone with an SSH URL) should use the workspace agent.
- The state "not synced" of a session is in memory. A restart of the server forgets it.
- Check the SSH flow in a built image against a real host.
