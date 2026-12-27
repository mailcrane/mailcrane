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
# checks above (so no hard marker), up to 3 attempts run: the wait before attempt 2 is <wait-seconds> but at least
# 120 s, the wait before attempt 3 is twice <wait-seconds> but at least 300 s (#3134: the nightly of 26 Dec failed three
# times inside one 90 s rate-limit window). Attempt 3 runs only if attempt 2 was rate limited too and passes the checks, so a real compile, test or
# lint failure, or a different resolution error, on attempt 2 ends it. A 429 on attempt 3 ends the step with an error line that names it.
# Every other resolution error keeps its single retry (2 attempts) after <wait-seconds> exactly. The tests stub sleep,
# so the 429 floors cost them no time. Callers: release.yml's nightly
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

# The 429 floors (#3134): a rate-limit window outlasts a 30 or 60 s wait.
rate_wait2=$((10#$wait_s))
if [ "$rate_wait2" -lt 120 ]; then rate_wait2=120; fi
rate_wait3=$((10#$wait_s * 2))
if [ "$rate_wait3" -lt 300 ]; then rate_wait3=300; fi

if [ "$rate_limited" -eq 1 ]; then
  echo "::warning title=Gradle resolution error::429 from the repository, retrying after $rate_wait2 s (up to 3 attempts)"
  sleep "$rate_wait2"
else
  echo "::warning title=Gradle resolution error::retrying once after $wait_s s"
  sleep "$wait_s"
fi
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
echo "::warning title=Gradle resolution error::429 again, retrying after $rate_wait3 s"
sleep "$rate_wait3"
log="$log_dir/attempt3.log"
run_once "$@"
code=$?
echo "gradle-retry.sh: the third attempt exited $code"
if [ "$code" -ne 0 ] && tr -d '\r' <"$log" | grep -Eq -e "$rate"; then
  echo "::error title=Gradle resolution error::429 from the repository on all three attempts (exit $code)"
fi
exit "$code"
