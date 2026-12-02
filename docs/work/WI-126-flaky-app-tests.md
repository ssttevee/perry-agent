# WI-126: Fix two flaky server tests on Linux

- Status: done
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

I reproduced both failures on Linux first. A throwaway container (6 CPUs) ran the whole `app` target. Both tests failed in about 4 of 8 runs.

### Cause 1: `a_restart_during_a_turn_sends_exactly_one_continue_prompt`

The cause is a timing problem of the test. The server code is correct.

- The fake restart stopped the daemon first and cut the link after it.
- The stop of the daemon ends the fake pi process. The old daemon then sent the "stopped, no process" state over the link that was still open.
- The server saw a busy session that lost its process. It recorded the cause `process_exit` (`api/state.rs`, event `SessionState`).
- The continue prompt then said "the agent process exited" and not "the workspace container restarted".
- The cut won the race in the other runs. Then the pool recorded `unknown_session`, which gives the text that the test expects.
- In a real container restart both orders can happen. In both cases the server sends exactly one continue prompt. Only the cause text differs. So the server needs no change.

Fix: `FakeHost::restart_cut` and `Forwarder::pause`. The helper pauses the forwarder (it drops new connections), cuts the link, restarts the daemon, and then resumes the forwarder. The client can never reach the old daemon during the restart. `restart_runner` and two other tests use it.

### Cause 2: `a_runner_that_goes_away_releases_the_guards`

The cause is a timing problem of the test. The server code is correct.

- After the restart the pool records `unknown_session` and sets the session to `stopped`.
- The server then sends the continue prompt at once (WI-112). The fake pi runs a normal short turn, and the session is `idle` after about 120 ms.
- `wait_status` polls each 50 ms. It can miss the short `stopped` state. The panic then shows `idle` and a `last_run_ended_at` that is a few ms after the prompt.
- A trace log of a failed run showed this order: connection lost, runner connected, "runner does not know the session", then the continue turn.

Fix: the test waits for the first continue prompt, then for `idle`, then for 0 guards. A guard that leaked from the lost run would keep the count above 0, so the test still finds it. The test also waits for `running` before it restarts the runner. The guard exists before the run starts, so `wait_guards(1)` was not enough.

I checked the other tests with `stopped` waits. They wait for an idle session, or they turn the continue off, so they have no second status change.

### Proof

All runs were on Linux (Debian, in a container with 6 CPUs and `--init`).

- The whole `app` target: 30 runs in a row, all passed. Before the fix it failed in about half of the runs.
- Test 1 alone: 30 runs in a row, all passed.
- Test 2 alone: 30 runs in a row, all passed.
- A code review by a codex child (gpt-6.1-terra) found no problems.
- I did not ask a codex child for a plan. The trace log gave the causes quickly, and the fixes are small.

### Checks

- Linux: `scripts/check-all.sh` passed (All checks passed.). The container had `--init` and a valid git dir for the checkout tests of `perry-git`. A container without them gives false failures (see below).
- macOS: `GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true scripts/check-all.sh` passed (All checks passed.).
- Windows: not run (the orchestrator runs it).
- After the merge of `main` (it had no new commits), the `app` target passed 10 more times in a row on Linux.

### What the orchestrator must check

- Run `scripts/check-all.sh` on Windows. The change is in test code only.
- `perry-git` tests `checkout_*` need a valid git repository in the working directory. In a container where the worktree `.git` file points to a missing host path, they fail. Mount the git directory.
- A container without an init process fails `cancel_kills_the_process_group` and `a_lost_connection_stops_execs_and_the_executor_connects_again`. The killed process stays a zombie, and `kill -0` still works on it. This is not a bug of the repository. Use `docker run --init`, or the image entrypoint.

## Follow-ups

- A prompt that is in flight when the runner restarts ends the session as `idle` with no loss record (the session never reached `running`). The user sees no continue. This is rare and was not part of this item. Check if the prompt route should tell the user.
- The real container restart can give the cause `process_exit` or `unknown_session`, depending on the order of the events. The two texts differ. Decide if the continue prompt should use one text for both.
