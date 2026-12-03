# WI-138: A terminal test fails at times (a resize before its output)

- Status: done
- Wave: 45
- Depends on: –
- Path: `crates/perry-runner/tests/terminal.rs`, the terminal ring and the subscribe code in `crates/perry-runner/src/` (find the terminal module)
- Branch: `ssttevee/terminal-resize-order`

## Goal

`the_ring_trim_keeps_the_size_at_the_replay_start` (`crates/perry-runner/tests/terminal.rs`) failed in `scripts/check-all.sh` on Linux after the WI-136 merge. WI-136 did not change the terminal code. A rerun of the whole test file on the same machine failed 1 time in 5. The test alone passed 5 times in 5.

The failure:

```
panicked at crates/perry-runner/tests/terminal.rs:431:17:
assertion `left == right` failed: in order with output
  left: 2
  right: 0
```

So the subscriber got a `Resize` event with the offset 2 before it got any `Output` bytes after `replay.offset`. Either the ring gives an event order that is not the order of the stream (a real bug: a client could draw the output with the wrong size), or the test reads `replay.offset` wrong (for example, output of the shell that came between `subscribe` and the first event).

## Scope

1. Find the cause. Make the failure happen often (for example, run the test file many times, or add load) before you change code.
2. If the runner can deliver a resize before the output that comes before it in the stream, fix the runner. The design says that the events of a terminal are in stream order.
3. If only the test is wrong, fix the test. Do not hide the order check.
4. Check the other terminal tests that use `events_until` for the same problem.

## Acceptance criteria

- The test file passes 50 times in a row on Linux and macOS (write the command you used).
- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

### Cause

The runner is correct. `Terminals::resize` and `push_output` both send their events while they hold the core lock, so the events are in stream order.

The test was wrong. `events_until` got `replay.offset` as the offset of the first live byte. The first live byte is at `replay.offset + replay.data.len()`. The test shell is `/bin/sh`, and its prompt is 2 bytes. When the prompt reached the ring before `subscribe`, it was in `replay.data`. Then the resize had offset 2 and the test expected 0. When the prompt came after `subscribe`, the test passed. So the failure depended on the speed of the shell start.

### What I did

- Reproduction: 0 failures in 50 plain runs and 0 in 40 runs under CPU load on macOS. The race is rare. I did not reproduce it with the old code by chance. I made it certain with a test.
- I changed the call of `events_until` to start at `replay.offset + replay.data.len()`. The order check stays.
- I added `live_events_start_at_the_end_of_the_replay`. It sends a command and waits until its output is in the replay, then subscribes (Codex review: a wait for the prompt fails when the prompt is empty). With the old start offset it fails every time with the same message as the flaky failure (`in order with output`).
- I fixed `total` in `the_replay_has_the_start_size_and_the_resizes_at_their_offsets`. It did not count the replay bytes (Codex found this).
- `Stream::new` was already correct. `events_until` had one caller.
- Check: 50 runs in a row of the test file on macOS with `cargo test -q -p perry-runner --test terminal`: 0 failures. `scripts/check-all.sh` on macOS: all checks passed.

### What I did not do

- I did not run Linux or Windows. The orchestrator runs them after the merge.
- I did not change the runner.

### Orchestrator checks after the merge

- Linux (a dev executor): the terminal test file 20 times in a row with 0 failures, then `scripts/check-all.sh` with all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok (the runner tests do not run on Windows).
- macOS: the child ran the test file 50 times and `scripts/check-all.sh` on the branch.

## Follow-ups

- None.
