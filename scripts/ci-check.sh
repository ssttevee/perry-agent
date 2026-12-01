#!/usr/bin/env bash
# Run scripts/check-all.sh for CI. Run it once more when only known flaky tests failed.
#
#   scripts/ci-check.sh
#
# The failure of a test that is not in the flaky list, a compile error, a fmt error or a clippy
# error fails at once. The first log stays in the job log. A repeat is written to the job
# summary, so that it stays visible.
set -uo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root" || exit 1

# Tests that depend on timing or on the load of the machine.
flaky='a_one_mebibyte_single_line_draws_in_wrap_mode|manage_servers_keeps_the_workspace_and_instance_groups|resize_and_limits|the_real_executor_enrolls_connects_and_runs_a_command|terminal_input_over_the_rate_limit_gets_an_error_and_is_dropped|removes_only_old_checkouts'

log=$(mktemp)
trap 'rm -f "$log"' EXIT

scripts/check-all.sh 2>&1 | tee "$log"
if [ "${PIPESTATUS[0]}" -eq 0 ]; then
  exit 0
fi

failed=$(sed -n 's/\r$//; s/^test \(.*\) \.\.\. FAILED$/\1/p' "$log")
if [ -z "$failed" ]; then
  echo "ci-check: the check failed, and no test failed. No repeat." >&2
  exit 1
fi
others=$(printf '%s\n' "$failed" | grep -Ev "(^|::)($flaky)\$" || true)
if [ -n "$others" ]; then
  echo "ci-check: these tests failed, and they are not known as flaky:" >&2
  printf '%s\n' "$others" >&2
  exit 1
fi

echo "ci-check: only known flaky tests failed. Run the checks again." >&2
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Flaky tests"
    echo "These tests failed in the first run, and the job ran the checks again:"
    printf '%s\n' "$failed" | sed -e 's/^/- /'
  } >>"$GITHUB_STEP_SUMMARY"
fi
exec scripts/check-all.sh
