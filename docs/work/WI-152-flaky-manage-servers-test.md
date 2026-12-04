# WI-152: The UI test of the manage servers groups fails at times

- Status: in-progress
- Wave: 48
- Depends on: –
- Path: `ui/perry-ui/src/views/settings/tests.rs` (`manage_servers_keeps_the_workspace_and_instance_groups`), `open_manage_servers` and the settings navigation in `ui/perry-ui/src/views/settings/mod.rs`
- Branch: `ssttevee/flaky-manage-servers-test`

## Goal

`manage_servers_keeps_the_workspace_and_instance_groups` failed one time in each of two separate items on macOS (WI-141 and WI-150). The failure: the selected target was the instance, not the workspace. The test passed in reruns. The WI-150 child thinks it is a race in `open_manage_servers` before the workspace list loads.

## Scope

1. Reproduce it (for example, run the UI test 50 times, with load). Write how often it fails.
2. Find the cause. If the app can open the wrong target for a real user (a list that loads late), fix the app. If only the test waits wrongly, fix the test. Do not hide the check.
3. The test passes 50 times in a row on macOS.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log
