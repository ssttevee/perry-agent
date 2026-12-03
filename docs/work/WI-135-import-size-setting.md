# WI-135: A setting for the size limit of an import

- Status: in-progress
- Wave: 44
- Depends on: 129
- Path: `crates/perry-server/src/api/state.rs`, the server config (`crates/perry-server/src/main.rs` and the config module), `crates/perry-protocol/src/import.rs`, `crates/perry-runner/src/daemon/import_ops.rs`, `docs/import-format.md`, `docs/install-manual.md`, `deploy/README.md`
- Branch: `ssttevee/import-size-setting`

## Goal

The first live import (2026-12-03) had a thread with its children of 384 MB. The limit of a bundle is 256 MiB, and the children must be in the same import as their parent. The user decided: the limit must be a setting that the admin can change by hand.

Now `ApiConfig.max_import_bytes` (256 MiB) goes to the route and the validator (`max_bundle_bytes`), but the server config never sets it. The runner has its own fixed limit for one session file (`MAX_SESSION_BYTES`, 256 MiB).

## Scope

1. Add a server setting for the limit of the tar file. Use the form of the other server settings (the config file and the environment variable, as the server does for similar values). The default stays 256 MiB. Refuse a value of 0. Log the value at the start when it is not the default.
2. The limit of one session file follows the setting: the runner must accept a session file up to the limit of the bundle. Find a way that works with an older runner for one version (for example, the server sends the limit, and an old runner keeps its fixed limit).
3. The other limits of section 2 of `docs/import-format.md` stay fixed (lines, attachments, counts).
4. A 413 `too_large` answer names the limit in bytes and the name of the setting, so the converter can tell the user what to change.
5. Docs:
   - `docs/import-format.md` section 2: the size of the tar file is a default that the server can change. A writer can make a larger bundle only for a server with a larger setting.
   - `docs/install-manual.md` and `deploy/README.md`: the setting, with a note on memory and disk (the route writes the body to a temporary file).
6. Tests: the setting from the config file and from the environment; a bundle over the default limit passes with a larger setting; the 413 message.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log
