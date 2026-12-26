#!/usr/bin/env bash
# Runs a Gradle command; retries it once, after a wait, only when it failed on a resolution error (#2688). A Maven
# Central rate limit (a 429) gets up to two retries (#2892).
#
#   gradle-retry.sh [<wait-seconds>] -- <gradle command...>
#
# The wait defaults to 30 s and must be a whole number. The command's output goes to the console and to a log
# file. On exit 0 the script exits 0. On failure the log is classified with grep (never loaded into a shell
# variable: it can be hundreds of MB, and it may have CRLF line ends): a retry happens only when the log has a
# resolution marker and no failure marker; a hard marker (compiler, test or lint output) always wins, so a real
# compile, lint or test failure is never retried. A bare failed task only blocks the retry when the log names no
# download or classpath-resolution cause. The last attempt's exit code is the script's.
#
# A 429 (#2892): when the first attempt's log has `Received status code 429` or `Too Many Requests` and passes the
# checks above (so no hard marker), up to 3 attempts run: the wait before attempt 2 is <wait-seconds>, the wait before
# attempt 3 is twice that. Attempt 3 runs only if attempt 2 was rate limited too and passes the checks, so a real compile, test or
# lint failure, or a different resolution error, on attempt 2 ends it. Every other resolution error keeps its single retry (2 attempts). Both waits come
# from the argument (0 in tests); nothing is hardcoded. Callers: release.yml's nightly
# (around the `cargo xtask ci --strict` step, whose Gradle run comes first, and the release build; a tag release keeps
# one attempt) and the android-test and android-apk jobs of ci.yml and the android-test job of cache-warm.yml (#2720), plus the android-lint steps of both and
# ci.yml's android-release step (#2745).
set -o pipefail

wait_s=30
if [ "$#" -gt 0 ] && [ "$1" != "--" ]; then
  wait_s="$1"
  shift
fi
if [ "$#" -eq 0 ] || [ "$1" != "--" ]; then
  echo "usage: gradle-retry.sh [<wait-seconds>] -- <gradle command...>" >&2
  exit 2
fi
shift
if [ "$#" -eq 0 ]; then
  echo "gradle-retry.sh: no command given" >&2
  exit 2
fi
case "$wait_s" in
  '' | *[!0-9]*)
    echo "gradle-retry.sh: the wait must be a whole number of seconds, got '$wait_s'" >&2
    exit 2
    ;;
esac

log_dir="$(mktemp -d)"
trap 'rm -rf "$log_dir"' EXIT

resolution='Plugin \[id: .*\] was not found in any of the following sources|Could not resolve |Could not GET '"'"'|Could not HEAD '"'"'|Could not download |Read timed out|Connection reset|Connect timed out|Received status code 5[0-9][0-9] from server'
# Hard failure markers come from the compiler, the test runners and lint themselves; they always win.
hard='^e: |Compilation error|error: could not compile|error\[E|test result: FAILED|There were failing tests|Lint found|panicked at'
# A task that merely failed (its own output has no hard marker above). A classpath download that timed out is
# reported under exactly such a line (`> Task :app:compileReleaseKotlin FAILED`), so the cause below beats it.
task='^> Task :.*([Cc]ompile|[Tt]est|[Ll]int|detekt|ktlint|checkFreeDependencies|[Vv]erify).* FAILED|Execution failed for task '"'"':[^'"'"']*(compile|Test|lint|check)'
cause='Could not resolve all (files|dependencies) for configuration|Could not download |Could not GET '"'"'|Could not HEAD '"'"

rate='Received status code 429|Too Many Requests'

run_once() { "$@" 2>&1 | tee "$log"; }

log="$log_dir/attempt1.log"
run_once "$@"
code=$?
if [ "$code" -eq 0 ]; then
  exit 0
fi

# Whether the failed log $1 may be retried: 0 when it may, else 1 after saying why on stderr. CRLF is stripped on the
# way into grep; the log file itself is not changed.
retryable() {
  if tr -d '\r' <"$1" | grep -Eq -e "$hard"; then
    echo "gradle-retry.sh: the build failed on a real failure marker; not retrying (exit $code)" >&2
    return 1
  fi
  if tr -d '\r' <"$1" | grep -Eq -e "$task" && ! tr -d '\r' <"$1" | grep -Eq -e "$cause"; then
    echo "gradle-retry.sh: a task failed with no download or resolution cause; not retrying (exit $code)" >&2
    return 1
  fi
  if ! tr -d '\r' <"$1" | grep -Eq -e "$resolution"; then
    echo "gradle-retry.sh: the build failed with no resolution marker; not retrying (exit $code)" >&2
    return 1
  fi
  return 0
}

retryable "$log" || exit "$code"
rate_limited=0
if tr -d '\r' <"$log" | grep -Eq -e "$rate"; then
  rate_limited=1
fi

if [ "$rate_limited" -eq 1 ]; then
  echo "::warning title=Gradle resolution error::429 from the repository, retrying after $wait_s s (up to 3 attempts)"
else
  echo "::warning title=Gradle resolution error::retrying once after $wait_s s"
fi
sleep "$wait_s"
log="$log_dir/attempt2.log"
run_once "$@"
code=$?
echo "gradle-retry.sh: the second attempt exited $code"
if [ "$code" -eq 0 ] || [ "$rate_limited" -eq 0 ]; then
  exit "$code"
fi

# A rate limit: a third attempt after twice the wait, only if attempt 2 was rate limited again and failed for no real reason.
retryable "$log" || exit "$code"
if ! tr -d '\r' <"$log" | grep -Eq -e "$rate"; then
  echo "gradle-retry.sh: the second attempt was not rate limited; not retrying again (exit $code)" >&2
  exit "$code"
fi
third_wait=$((10#$wait_s * 2))
echo "::warning title=Gradle resolution error::429 again, retrying after $third_wait s"
sleep "$third_wait"
log="$log_dir/attempt3.log"
run_once "$@"
code=$?
echo "gradle-retry.sh: the third attempt exited $code"
exit "$code"
