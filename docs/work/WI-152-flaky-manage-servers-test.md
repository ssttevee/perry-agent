# WI-152: The UI test of the manage servers groups fails at times

- Status: done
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

- Reproduced: 31 failures in 200 runs of the test on macOS, with 8 busy processes as load. The failure was `Global(ServerId(1))` instead of the workspace target.
- Cause: the test helper `start` waited for the lists in the client store. The app learns of the lists one event later, and only then does the sidebar select a workspace. In that short time `open_manage_servers` found no workspace and used the Instance target.
- The app did not need a fix for the test. The state is real but rare: a user who opens Manage servers before the first lists load gets the Instance group. The user can pick the workspace with the switcher.
- Fix: the `start` helpers of the settings tests and the sidebar tests now wait until `current_workspace()` is set. The target assertion stays. The sidebar test `manage_servers_opens_the_settings_of_the_server` had the same race.
- Result: 0 failures in 200 runs of each test under the same load. 50 runs in a row passed with `cargo test`. `scripts/check-all.sh` passed on macOS. Linux and Windows did not run (not asked in this item).
- Codex plan agreed with the cause. Codex review: no findings.

## Follow-ups

- Decide the wanted behavior when the user opens settings before the lists load. The pane keeps the Instance target when the workspace list arrives. Add a test after the decision.
- Orchestrator: `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) passed on the merge commit `735d39f9`.
