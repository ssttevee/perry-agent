# WI-090: Home runner: snapshots, run_on, list_runners, sync back

- Status: in-progress
- Wave: 24
- Depends on: 087
- Path: `crates/perry-runner`, `docker/runner/pi/perry/`
- Branch: `ssttevee/runner-snapshots-run-on`

## Goal

The home runner side of remote commands. See `docs/design-v6.md` section 5.

## Scope

- Snapshots (5.2 step 2) with a temporary index, refs `refs/perry/snapshots/<session>/<n>`, keep the last 20.
- Bundles (5.2 step 3) with a base of the last snapshot that the executor acknowledged for the session (kept in memory and in a small file under the session's `.perry` state, so that a runner restart does not send everything again).
- The file rules (5.3): `.perry/sync.toml`, the `include` and `exclude` of the call, forced files, the 10 MiB limit.
- Loopback API and the pi extension tools `list_runners` and `run_on` (5.1), with abort that sends `ExecCancel`, the output limit, parallel calls.
- Sync back (5.2 step 7) with `git merge-tree --write-tree` and a write of only the changed paths; conflicts in the result.
- A server request "sync a snapshot to executor X for session S" for terminals on executors (WI-088 sends it), if the protocol from WI-087 has it.

## Acceptance criteria

- Rust tests with a fake server: snapshot contents (untracked yes, ignored no, a forced `.env` as a forced file, `exclude`), incremental bundles, a merge of a result with and without a conflict, cancel.
- Extension tests (`index.test.mjs` style) for the two tools.
- `scripts/check-all.sh` passes.

## Log
