# WI-132: Three UI tests fail on Windows (no Tokio reactor)

- Status: in-progress
- Wave: 41
- Depends on: 116
- Path: `ui/perry-ui/src/views/tests.rs`, `ui/perry-ui/src/views/settings/`, `crates/perry-client-core/src/http.rs`, and the code that the cause points to
- Branch: `ssttevee/windows-ui-tests`

## Goal

`scripts/check-all.sh` on Windows fails in `ui: cargo test` with three tests. All other UI tests (589) pass. The same tests pass on Linux and macOS.

- `views::tests::back_from_the_settings_skips_a_session_that_is_gone`
- `views::tests::the_settings_open_with_a_key_hide_the_sidebar_and_go_back_with_escape`
- `views::tests::the_narrow_layout_is_a_stack_of_views_with_back_steps`

The panic is in `tokio-1.54.1/src/net/tcp/stream.rs:167`: "there is no reactor running, must be called from the context of a Tokio 1.x runtime". The backtrace (Windows, `RUST_BACKTRACE=1`) goes from the test body through `TestAppContext::run_until_parked`, the GPUI test scheduler, `settings::common::spawn_op`, `SettingsPane::ask_me`, `store.me()`, `http.me()` and `send_raw` (`http.rs:89`). The test enters a multi-thread runtime (`test_runtime()`, `runtime.enter()`) at the start.

## Scope

1. Find why the Tokio context is missing on Windows only. Look at the order in which the test helpers (`cached_store`, `shell`) make and drop runtimes or guards, and at the threads that GPUI uses on Windows.
2. Fix the cause. Prefer a fix in the code when a real app on Windows can hit the same problem (for example, a request that is started outside the runtime). If only the test setup is wrong, fix the test setup.
3. Do not skip the tests on Windows unless the cause is in GPUI and cannot be fixed here. Then use `#[cfg_attr(windows, ignore = "<reason>")]` and write the reason.

## Acceptance criteria

- The three tests pass on Windows, and `ui: cargo test` passes on Linux and macOS.

## Log

## Follow-ups
