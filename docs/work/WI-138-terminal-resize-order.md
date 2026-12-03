# WI-138: A terminal test fails at times (a resize before its output)

- Status: in-progress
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
