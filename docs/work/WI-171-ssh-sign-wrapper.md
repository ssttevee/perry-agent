# WI-171: Commit signing with a locked SSH key

- Status: todo
- Wave: – (backlog)
- Depends on: – (WI-164)
- Path: `crates/perry-runner` (`ssh.rs`), `docker/runner` (the image `gitconfig`), `docs/design-v11.md` section 3
- Branch: –

## Goal

Git can sign commits with an SSH key (`gpg.format = ssh`). Git calls `ssh-keygen -Y sign`. A key without a passphrase is in the agent, and signing works (checked on 2026-12-05 in the dev image: git 2.39.5, OpenSSH 9.2).

A key with a passphrase is a locked file `slotN` (design v11 section 3.2). `ssh-keygen` asks `Enter passphrase: ` with no file name. The helper of section 3.3 answers only a prompt that names a slot file, so it refuses, and the commit fails. Signing works only while an earlier ssh call has unlocked the key.

The user accepts keys without a passphrase for now. This item is also the base for keys on a security key or a passkey later: those keys need a program between git and the key in any case.

## Scope

1. A wrapper `perry-runner ssh-sign` that git uses as `gpg.ssh.program`. It finds the slot from the public key of `user.signingkey`, unlocks the key through the dialog of section 3.3 when it is not in the agent, and then calls `ssh-keygen` with the agent (`-U`).
2. The image sets `gpg.ssh.program` in the system git config, so a dotfile needs only `gpg.format`, `user.signingkey` and `commit.gpgsign`.
3. A key that is not in the agent of the session gives a clear error, not a passphrase prompt.
4. Tests with a fake `ssh-keygen` and the helper socket.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
