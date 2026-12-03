# WI-135: A setting for the size limit of an import

- Status: done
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

### What I did

- The setting is `api.max_import_bytes` (config file) and `PERRY_API_MAX_IMPORT_BYTES` (environment variable). The variable replaces the file. The default is 256 MiB (the new constant `DEFAULT_MAX_BUNDLE_BYTES` in `perry-protocol`). `load_config` refuses 0 (from the file or the variable) and a value that is not a whole number. The server logs the value at the start when it is not the default.
- `ImportOp::Put` has a new optional field `max_session_bytes`. The route sets it on each chunk of a session file when the setting is above the default. The runner uses it as the limit of the session file (default 256 MiB). The limit of an attachment and the line limit stay fixed.
- Old runner: it ignores the new field (no `deny_unknown_fields`) and keeps its limit of 256 MiB. So a bundle above 256 MiB works with an old runner only when each session file is below 256 MiB. For the default setting, the route sends no new field, so nothing changes.
- The 413 `too_large` message gives the limit in bytes, the setting name and the variable name. The byte count of the body uses saturating addition.
- Docs: `docs/import-format.md` (sections 2.1, 6 and 7), `docs/install-manual.md` (table and a new section with the notes on disk and memory), `deploy/README.md`, `docs/perry-server.example.toml` and `docs/design.md`.
- Tests: the setting from the file and from the variable, and the refused values (`config.rs`); the wire form of `Put` with and without the field; the limit in the runner (exact limit, one byte more, attachment not limited); a bundle above 256 MiB that gets 413 with the default and 201 with a larger setting, with the limit on each session chunk; no field for the default setting; the text of the 413 message.
- Checks: `scripts/check-all.sh` passes on macOS. Linux and Windows are for the orchestrator.
- Codex plan (`gpt-6.1-terra`): I used it. It added the shared default constant, the limit on every chunk (not only the first), the test above the real default and the notes on memory. Codex review: one low finding. The text of the install manual said that memory use does not grow with the bundle. I changed it: the validation keeps data for each entry.

### What I did not do

- No change to the chunk size (4 MiB). No migration (none needed).
- The compose file does not pass `PERRY_API_MAX_IMPORT_BYTES` to the server container. An admin adds it to the environment or sets `max_import_bytes` in `perry-server.toml`.
- No change to the other limits of section 2.1.

### Decisions

- The field is sent only above the default, so a new server with a default setting sends the same bytes as before.
- The new test with a bundle of about 257 MiB takes about 30 s and uses a few hundred MB of memory in the fake runner.
- Merge note for WI-134: my edits in `crates/perry-server/tests/imports.rs` are the `..` in one `ImportOp::Put` pattern (in `staged`), the 413 test and new tests after it.

### Orchestrator checks after the merge

- Merge commit with WI-134 and WI-135 together.
- `scripts/check-all.sh` on Linux (a dev executor): all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok.
- `scripts/check-all.sh` on macOS: all 9 steps ok.

## Follow-ups

- Pass `PERRY_API_MAX_IMPORT_BYTES` through `deploy/compose.yaml` and `setup.sh` if admins ask for it.
- A runner that sends its own limit in the hello message would let the server refuse a too large session file before it sends data (now the runner refuses it in the middle of the transfer).
