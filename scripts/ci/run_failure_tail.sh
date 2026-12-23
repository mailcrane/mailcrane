#!/usr/bin/env bash
# The failure tail of a workflow run (#2320): the first failed job and step of this run and attempt, and the
# cleaned last lines of that job's log, appended to $GITHUB_STEP_SUMMARY. The same rule and the same
# cleaning as ci-ok's "Name the first failed step" (#2263), for workflows that have no ci-ok
# (maestro.yml, record-goldens.yml).
#
# Run from a checkout whose `base/scripts/ci` is main's, never the PR's own tree:
#   bash base/scripts/ci/run_failure_tail.sh
# Env: GH_TOKEN, REPO, RUN, ATTEMPT, WORKFLOW (shown in the heading); optional SELF (this job's name,
# default failure-tail).
#
# It never changes the run's verdict: every failure warns and exits 0. The log is the code under test's text,
# so it only goes through failed_step_tail.py into the summary, inside a fence; this script prints no log text
# and no job or step name to stdout (no workflow commands from data). Names are data, in env or jq --arg, and
# are shown as one code span.

REPO="${REPO:?}"
RUN="${RUN:?}"
ATTEMPT="${ATTEMPT:-1}"
WORKFLOW="${WORKFLOW:-workflow}"
SELF="${SELF:-failure-tail}"
SUMMARY="${GITHUB_STEP_SUMMARY:-/dev/null}"
# Seconds each of the log fetch and the log reading may take (a test on a slow runner raises it, #2760).
LIMIT="${FAILURE_TAIL_TIMEOUT:-60}"

# Every give-up says so in the summary too (#2760), so a run never shows nothing: the reason is one of this
# script's own fixed sentences, never data. Best effort: a summary that can't be written stays unwritten.
warn() {
  echo "::warning::$1"
  printf '### %s: the failure tail could not be fetched\n\n%s\n' "$(printf '%s' "$WORKFLOW" | tr '`\r\n' '   ' | cut -c1-100)" "$1" 2>/dev/null >> "$SUMMARY"
  exit 0
}

jobs=$(set -o pipefail; gh api "repos/$REPO/actions/runs/$RUN/attempts/$ATTEMPT/jobs" --paginate --jq '.jobs[]' 2>/dev/null | jq -s . 2>/dev/null) \
  || warn "Couldn't list the run's jobs for the failure tail."
[ -n "$jobs" ] || warn "Couldn't list the run's jobs for the failure tail."

# Only jobs whose own conclusion is failure: a step with continue-on-error can fail inside a job that passed.
# This job is left out. The same step rule as ci-ok's: the first step with conclusion failure.
pick='[.[] | select(.conclusion == "failure" and .name != $self) | . as $j | .steps[]? | select(.conclusion == "failure") | {job: $j.name, id: $j.id, step: .name}] | first // empty'
first=$(jq -c --arg self "$SELF" "$pick" <<< "$jobs" 2>/dev/null) || warn "Couldn't read the run's jobs for the failure tail."
[ -n "$first" ] || exit 0

clean='gsub("[`\r\n]+"; " ") | .[0:200]'
job=$(jq -r ".job | $clean" <<< "$first")
step=$(jq -r ".step | $clean" <<< "$first")
id=$(jq -r '.id' <<< "$first")
case "$id" in '' | *[!0-9]*) warn "The failed job has no usable id for the failure tail." ;; esac
others=$(jq -r --arg self "$SELF" --arg job "$(jq -r .job <<< "$first")" '[.[] | select(.conclusion == "failure" and .name != $self and .name != $job)] | length' <<< "$jobs")

if [ ! -f base/scripts/ci/failed_step_tail.py ]; then
  warn "main has no scripts/ci/failed_step_tail.py to read the failed job's log with."
fi
work=$(mktemp -d) || warn "No temporary folder for the failure tail."
# --allow-escape-sequences: gh refuses a response with ANSI colour (Gradle's, cargo's); the script strips it.
if timeout "$LIMIT" gh api --allow-escape-sequences "repos/$REPO/actions/jobs/$id/logs" > "$work/job.log" 2>/dev/null \
  && timeout "$LIMIT" python3 -I base/scripts/ci/failed_step_tail.py --log "$work/job.log" \
    --job "$(jq -r .job <<< "$first")" --step "$(jq -r .step <<< "$first")" --out "$work/tail.md" 2>/dev/null; then
  tail_md=$(cat "$work/tail.md")
else
  warn "Couldn't read the failed job's log for the failure tail."
fi

# Workflow name too is the workflow file's own text: one line, no backticks.
wf=$(printf '%s' "$WORKFLOW" | tr '`\r\n' '   ' | cut -c1-100)
out="### $wf: failed: \`$job > $step\`"
if [ "$others" != 0 ]; then
  out="$out"$'\n\n'"See the other failed jobs in the run."
fi
# The summary may hold 1 MiB; ci-ok's cap is 60,000 characters, and past it the tail goes, not the step name.
if [ "$(( ${#out} + ${#tail_md} + 2 ))" -le 60000 ]; then
  out="$out"$'\n\n'"$tail_md"
else
  echo "::warning::The failed job's log tail is too long for the run summary."
fi
# A write that fails is tried twice more: on Windows a virus scanner or indexer can hold the file for a moment.
# One append of a finished file, so a retry never leaves a half block before a whole one.
printf '%s\n' "$out" > "$work/summary.md" || warn "Couldn't stage the run summary."
written=
for n in 1 2 3; do
  if cat "$work/summary.md" 2>/dev/null >> "$SUMMARY"; then written=1; break; fi
  [ "$n" -lt 3 ] && sleep 1
done
[ -n "$written" ] || warn "Couldn't write the run summary."
exit 0
