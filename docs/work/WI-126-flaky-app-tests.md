# WI-126: Fix two flaky server tests on Linux

- Status: in-progress
- Wave: 39
- Depends on: 112
- Path: `crates/perry-server/tests/app.rs`, and the server code that the tests find to be wrong
- Branch: `ssttevee/fix-flaky-app-tests`

## Goal

Two tests in `crates/perry-server/tests/app.rs` fail about 2 times in 5 on Linux (Debian, in a workspace container, 6 CPUs). They pass more often on macOS. A flaky test hides real failures, and `AGENTS.md` does not allow a skip only because a test is flaky.

- `a_restart_during_a_turn_sends_exactly_one_continue_prompt`: the assert at about line 2164 fails. The first continue prompt does not start with the text "[Perry] Your last turn stopped because the workspace container restarted".
- `a_runner_that_goes_away_releases_the_guards`: `wait_status` panics at about line 525 ("session did not reach ..."), after about 6.7 s.

## Scope

1. Find the cause of each failure. Decide if the server code has a race (a real bug) or if the test has a timing problem. Write the cause in the log.
2. Fix the cause. Prefer a fix in the server code when the race can happen in real use. Do not only make the timeouts longer, unless the log shows that the time is the only problem.
3. Look for the same pattern in the other tests of `app.rs` (for example a check of a status that can change two times).

## Acceptance criteria

- Each of the two tests passes 30 times in a row on Linux: `for i in $(seq 30); do cargo test -q -p perry-server --test app -- <name> || break; done`. Also run them in parallel with the other tests of `app.rs` 10 times.
- `scripts/check-all.sh` passes on Linux. The orchestrator runs it on macOS and Windows.

## Log

## Follow-ups
