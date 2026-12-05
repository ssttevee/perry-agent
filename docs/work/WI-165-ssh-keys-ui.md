# WI-165: SSH keys: clients and the password dialog

- Status: review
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

- Client core: `SshKeyLevel` (`Global`, `Workspace`, `User`) and the calls `ssh_keys`, `generate_ssh_key`, `import_ssh_key` and `delete_ssh_key` in the API client and the store. The store keeps no key list, no passphrase and no private key.
- UI: the page `SshKeysView` at three levels: Workspace > SSH keys (all members read, owners and admins write), Instance > SSH keys (admins) and the new group Account > SSH keys (each user on the server of the target). Each page has the list (name, type, fingerprint, passphrase yes or no, public key, copy button), Generate (optional passphrase, entered twice), Import (paste the key) and Delete (two presses).
- Password dialog: `DialogKind::Input` has `password` and `message`. A password dialog hides the input and shows the message of the server. The answer is `value` or `cancelled`.
- Masked input: `TextInput` masking now works for multi-line text (line breaks stay). It keeps no clear copy in the frame state, and `text_for_range` gives the masked text to the platform. New `TextInput::wipe` drops the text without a window.
- Fixture: the routes of the three levels (rights, limits, 409, sync header, a user list for each user), `set_ssh_keys_supported`, and a password dialog (a prompt with the word "passphrase"). The fixture never gives a stored secret back; tests use `*_equals` accessors.
- Secret handling: the inputs are cleared before the request and on each validation failure, request failure, Cancel, Escape, page change, loss of the write right and retarget. The password dialog input is dropped when the answer starts (value or cancel) and when the dialog closes. Errors with a secret in the text are replaced. The dialog shows a fixed error text.
- Tests: client core (paths, bodies, sync, errors, redacted Debug), fixture routes, UI pages (list, generate, import, delete, rights, copy, clear on leave, old server), the password dialog (hidden, send, cancel), the masked multi-line input.
- Checks: `scripts/check-all.sh` passes on macOS (last run: all steps ok). One run showed `resize_and_limits` of `perry-runner` fail. It passed alone three times and in the next full run, so it looks flaky under load. Linux and Windows were not run (the task said to run macOS only).

### Decisions

- The import form has no passphrase field. The route takes `{name, private_key}`. An encrypted key stays encrypted and the server reads the public part without the passphrase.
- The Account group shows when the target has a server. The user key route needs a server, and the App group has none.
- Workspace members without the right read the list and copy public keys. They get no write controls.
- Scrub: an error that has the passphrase or a line of the key is replaced by a plain network error.

### Codex

- Plan (gpt-6.1-terra, high): used. It found the import passphrase mismatch and the IME text risk.
- Review (gpt-6.1-terra, high): 4 findings, all fixed: secrets kept after a validation failure, a password kept in the dialog on cancel or failure, a clear copy in the frame state of a masked input, and server error text that can show an answer.

## Open points

- A GUI check by hand is open (masked multi-line paste of a real key, copy to the clipboard, the dialog on a real ssh unlock against a server of WI-164).
- Linux and Windows runs of `scripts/check-all.sh` are open.

### Orchestrator checks after the merge

- `main` at `e124c5d3` (WI-165, WI-167 and WI-168): `scripts/check-all.sh` on Linux (11 steps, with `CARGO_BUILD_JOBS=2` for the memory of the machine) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- A Cancel and Escape in the password dialog share one path with other dialogs; a later item can add a visible "Wrong passphrase" state if the server sends the second try with the same request id.
- Check the stability of `resize_and_limits` in `perry-runner` under load.
