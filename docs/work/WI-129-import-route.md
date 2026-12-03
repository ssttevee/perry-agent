# WI-129: Session import route and runner request

- Status: in-progress
- Wave: 42
- Depends on: 128
- Path: `crates/perry-server/src/api/`, `crates/perry-runner/`, `crates/perry-protocol/`, a migration `0129_*.sql`
- Branch: `ssttevee/import-route`

## Goal

Item I2 of `docs/research/t3-import.md` section 9.2. Perry imports the root threads of a `perry-import-v1` bundle (`docs/import-format.md`, WI-128) into a workspace.

## Scope

- `POST /workspaces/{ws}/imports` (right `Edit` on the workspace), with the bundle as the body and its own body limit. The answer lists `{key, session_id}` and the warnings.
- The runner request `import_session`: write each session file through a temporary name and a rename, rewrite `header.cwd`, check the path rules, never overwrite. An old runner answers `unsupported`.
- The rows: the worktree on the thread branch (or a chat directory), the session row, `pi_session_file`. Status `idle`.
- Idempotency: `sessions.imported_from` (unique per workspace). A second import of the same thread gives the same session or 409.
- Cleanup on failure: rows, worktree and files.
- The route refuses a thread whose project is not in the workspace. It does not make workspaces or projects.
- Treat the bundle as untrusted (research section 5.4).

## Log

## Follow-ups
