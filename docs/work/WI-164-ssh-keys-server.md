# WI-164: SSH keys: server, runner, agents and the passphrase dialog

- Status: in-progress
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

## Follow-ups
