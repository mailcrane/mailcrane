#!/usr/bin/env bash
# Runs a Gradle command; retries it once, after a wait, only when it failed on a resolution error (#2688).
#
#   gradle-retry.sh [<wait-seconds>] -- <gradle command...>
#
# The wait defaults to 30 s and must be a whole number. The command's output goes to the console and to a log
# file. On exit 0 the script exits 0. On failure the log is classified with grep (never loaded into a shell
# variable: it can be hundreds of MB, and it may have CRLF line ends): a retry happens only when the log has a
# resolution marker and no failure marker; a failure marker always wins, so a real compile, lint or test
# failure is never retried. The second attempt's exit code is the script's. Only the nightly build calls it
# (release.yml); a tag release keeps one attempt.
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
failure='^e: |Compilation error|error: could not compile|error\[E|^> Task :.*([Cc]ompile|[Tt]est|[Ll]int|detekt|ktlint|checkFreeDependencies|[Vv]erify).* FAILED|There were failing tests|Lint found|Execution failed for task '"'"':[^'"'"']*(compile|Test|lint|check)'

run_once() { "$@" 2>&1 | tee "$log"; }

log="$log_dir/attempt1.log"
run_once "$@"
code=$?
if [ "$code" -eq 0 ]; then
  exit 0
fi

# CRLF is stripped on the way into grep; the log file itself is not changed.
if tr -d '\r' <"$log" | grep -Eq -e "$failure"; then
  echo "gradle-retry.sh: the build failed on a real failure marker; not retrying (exit $code)" >&2
  exit "$code"
fi
if ! tr -d '\r' <"$log" | grep -Eq -e "$resolution"; then
  echo "gradle-retry.sh: the build failed with no resolution marker; not retrying (exit $code)" >&2
  exit "$code"
fi

echo "::warning title=Gradle resolution error::retrying once after $wait_s s"
sleep "$wait_s"
log="$log_dir/attempt2.log"
run_once "$@"
code=$?
echo "gradle-retry.sh: the second attempt exited $code"
exit "$code"
