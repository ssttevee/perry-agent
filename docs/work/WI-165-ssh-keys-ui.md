# WI-165: SSH keys: clients and the password dialog

- Status: in-progress
- Wave: 56
- Depends on: 164 (API contract)
- Path: `crates/perry-client-core`, `ui/perry-ui` (three settings pages and the password dialog), `ui/fixture`
- Branch: `ssttevee/ssh-keys-ui`

## Goal

Implement section 3.4 of `docs/design-v11.md`: the SSH key pages at the instance, workspace and account levels, and the hidden input for a `ui_request` with the `password` flag.

## Scope

1. Client core: the key routes of WI-164.
2. UI: list, generate (with an optional passphrase), import (paste, optional passphrase), copy the public key, delete. The password dialog hides the input.
3. Fixture: the routes and the dialog.
4. Tests: each page, the rights, the copy, the password dialog.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
