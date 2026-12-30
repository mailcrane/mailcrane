<#
.SYNOPSIS
One table of every open PR's real state, so nothing sits conflicting, red or cleared unnoticed (#687).

.DESCRIPTION
FLAKY REPEAT (#2553, sweep-flaky.ps1): a test that failed in CI in 2 or more distinct PRs (or main) in 7 days, from re-run passes,
merge-queue ejections and failed pushes to main, with its Flaky: issue or UNFILED; UNFILED fails the sweep, `flakyRepeat` in -Out json.
MERGE-GROUP FAIL (#3191, sweep-flaky.ps1): each failing test of a failed merge-queue run in 24 h (PR, job, test, its Flaky:
issue, the run link). The lead's live table sweep (DEV_SYNC_SEAT mailbot.lead) opens one Flaky: issue per test, or adds the run link to the open one (at most 5
writes a sweep; on another seat or with -NoIssueWrites it only prints them); it never re-queues, labels or comments on the PR. `mergeGroupFail` in -Out json.
Read-only apart from the schedule kick (below) and those issue writes. One GraphQL call for every open PR, plus one jobs call per red run to name its failed step.
Each row has:
- the merge state (mergeable, mergeStateStatus);
- ci-ok on the head, by the first failed step (rule 82), not by the run's conclusion, which the fast
  fail turns into "cancelled";
- whether the head has any CI at all (rule 76);
- review: cleared at the head, by review's `mailbot-review/cleared` commit status on it (#700's
  Get-ReviewClearance; only a writer can set one, rule 96);
- QA, for a PR that touches android/: QA's `mailbot-qa/passed` status on the head (#762), not a label; wip and hold labels;
- who it's waiting on (Waiting: queue; owner for a conflict, red or cancelled CI or a queue ejection;
  owner (wip); CI or CI (draft); owner (draft); review; owner (findings) when review's
  `mailbot-review/findings` failure is on the head, set by findings.ps1, until a push or a clearance (#1822);
  QA; owner (QA findings) when QA's `mailbot-qa/findings` failure is on the head, set by qa-pass.ps1 -Fail;
  lead), and how many minutes since anything happened;
- when the head was pushed: the later of the newest force push and the head's first `CI` run, since
  GitHub's pushedDate is always null; with neither, the commit time, which the seat tables call
  "committed", not "pushed" (#1822);
- the merge queue: in it, or removed from it (with GitHub's reason) since the last push.

Flags: CONFLICT, CI-FAIL (with the failed job's step; a run fast-fail cancelled after a job failed counts,
#1119), CI-CANCELLED (the newest run was cancelled with no failed job: superseded or cancelled by hand, so
it needs a re-run or a push), NO-CI (the head has had no CI for over 5 minutes),
QUEUE-EJECTED, QA-STALL (a cleared, green android/ PR with no QA pass on its head for over 20 minutes,
from the later of the clearance and the green ci-ok; rule 118, #946), IDLE (over 60 minutes with no
activity, while waiting on someone), READY-TO-QUEUE, and UNQUEUED (ready to queue for over 10 minutes but
not in the merge queue: a stuck auto-queue or a lapsed app token; #951, rule 120)
(cleared at the head, green, QA done or not needed, not queued).

In the ALERTS table (sweep-alerts.ps1), each failing the sweep and in `-Out json`'s `alerts`: GAP and REPORT DUE (#2640: over 60 min since the previous live sweep, and a 07:00 UTC inside that gap), SEAT-BLOCKED (#1464: a
running seat with a board item In progress whose newest session log ends with a tool call with no result for over
20 min; a seat waiting on a foreground sub-agent is judged by that sub-agent's newest transcript, #2521), MAIN PUSH FAILED (#1464: the newest completed ci.yml push run on main didn't succeed; its sha and failing
job), QUEUE BLOCKED
(#2128: a cleared head auto-queue refused, with the reason from its note on that head, the owner and the
note's age) and STAGE-WAIT (#2129: a fleet PR waiting too long for the seat that owns its next step: review
90 min, queue 60 min, push after findings 120 min; one row per PR, none where UNQUEUED, QUEUE BLOCKED or
FINDINGS-STALE already names it).

Two more tables (#738): IDLE SEATS, the seats with nothing on GitHub showing them at work (rule 114,
#929): no board item In progress or In review (QA: in QA), no push to one of their PRs in the last 20
minutes, and no open PR waiting on them. A PR's seat is its board item's Seat field. Each idle row says
why (the last push, if any), and SEATS AT WORK prints each busy seat's evidence. Each idle seat comes
with the highest-severity agent-ready issue in its lane (the $Lanes table) that's free, unblocked and
touches no open fleet PR's files: sev:1 first, then the lowest milestone, then the oldest (#1844); sev 4-5 and unrated issues are never suggested. The table judges dev1, lead and qa, the seats with lanes (#1234), plus
dev2, dev3 or docs only while one runs as a seat of its own; those get no suggestion. And DECISIONS, every item labelled needs-lead with its age and the
seat that asked, flagged DECISION-STALE over 15 minutes with the alert line to post (rule 98).

A further table flags issues whose state disagrees with merged work (#716), reporting only:
ISSUE-OPEN-AFTER-MERGE (a merged PR into website or a stacked parent closes it, but it's open) and
ISSUE-CLOSED-WITHOUT-FIX (closed as completed in the last 7 days while the PRs linked to close it are
all unmerged).

Three more issue flags (#1076), from the lifecycle audit: SPECCED-UNLABELLED (an open issue with a spec
comment over 2 hours old, by the `<!-- mailcrane:spec -->` marker or a comment opening with
`**mailbot.spec: spec`, but no agent-ready label; the row names `label-ready.ps1`), READY-UNDISPATCHED
(agent-ready over 6 hours, by the label's event, with no open PR naming it and no board item In progress or
In review; sev 1-3 only, ordered by sev, lowest milestone, oldest, pipeline items marked; sev 4-5 issues are counted on one READY-HELD-SEV row and unrated ones get an UNRATED row, #1844) and STALE-TASK (a board item not Done whose issue is closed
or whose PR merged).

OVERDUE-WAKE (#3257), in the issue table with Issue 0: an always-on seat (lead, dev1, review, qa; not the one running the
sweep, by DEV_SYNC_SEAT, nor one left out of -ExpectedSeats) whose `nextWakeDue` in its wake-gate state has passed: its
last wake-up may have ended without ScheduleWakeup. dev1 has no row while the board shows a dev1 item In progress (it
skips the gate then), nor within 65 min of the last Status change of a dev1 item, nor when the board isn't read in full (-NoBoard, a failed page).
Read on a live table sweep on this machine, or wherever MAILCRANE_WAKE_DIR names the folder.

MIGRATION CLASH (#992, rule 126): the store applies its migrations in order under PRAGMA user_version,
so two open PRs that add the same leading number (#950 and #978 both added 0033), a number already on
main, or a number past the next free one with nothing open in between, means a rename, a conflict and a
re-review. Each row names the PRs and the order they should take.

OVERLAP (#2686): two cleared fleet PRs that change the same Rust or Kotlin source file (`.rs`, `.kt`; Cargo.lock, docs,
XML and the like never count; same base only). Only the older is queued, the newer waits (auto-queue.ps1 holds it), or it
conflicts after the older merges and needs a merge of main, a re-review and maybe a QA re-run. One row per waiting PR:
Number (the newer), PRs (`#older, #newer`) and Detail (the file). Three PRs on one file give two rows that both name the
oldest. Both scripts share pr-overlap.ps1. A candidate is a PR with the fleet label and no wip or hold, not a draft,
not queued, cleared at its head and not ejected since; one cleared over 24 hours ago holds nobody. A PR in FILES CUT SHORT
is skipped (an incomplete list is no evidence). A rename's old path isn't in the list, so a rename against an edit isn't
seen. The row is information: it doesn't turn the exit code to 1.

Exit code: 0 with no flags, 1 when any row has one, 2 when GitHub can't be read. With -Out json it's 0
whenever GitHub could be read: the flags are in the JSON, and a build step that reads it shouldn't fail.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER Json
Read the GraphQL answer from this file instead of calling GitHub, and skip the jobs calls (for tests).

.PARAMETER Out
table (default): the tables above, for people. json: one JSON object on stdout and nothing else, with
`generatedAt`, `repo`, `prs` (the PR rows), `issues`, `decisions`, `seats` and `boardGaps`, for the
website's /admin board (#689), so its stage and flag rules are this script's and nowhere else.

.PARAMETER Report
Prints the owner report (#1070) for the tracker issue (#1069): headline, Needs you, Numbers with trends,
What changed for users, Problems and Next up. The script fills in every number and list (owner-report.ps1);
the lead writes the parts marked <!-- LEAD: ... -->. Its hidden data comment carries the numbers the next
report's trends compare with. Exit 0 with a report to post; exit 3 for an hourly window with nothing new
(no merge, no new bug, no new serious bug, nothing new needing the maintainer), when nothing is posted.
With -Json, the fixture's `report` object holds `comments` (#1069's), `merged`, `runs` (CI's), `checklist`
(#917's body), `issueStates` (number -> state, createdAt), `bugs`, `dataLoss` and `needsHuman`.

.PARAMETER ReportDir
With -Report, a folder: the report is written there as two files and not printed (#1271). owner-report-discord.txt
holds the Discord text in messages of at most 2,000 characters, one per block, split by a line `<!-- next message -->`
(post each message to #reports in order); owner-report-data.txt holds only the hidden report-data comment, for
`gh issue comment 1069 --body-file`. The report goes to Discord only; #1069 gets nothing else. The sizes are printed.
The Discord text has no HTML (Discord shows it as literal text): each lead placeholder is a `[LEAD: ... at most N
characters]` fill-in to replace with the lead's text, and the sizes are measured with every fill-in at its N, so a
message whose fill-ins stay within their N is at most 2,000 characters (a longer fill-in can overflow: count it). The
merged-changes list, for the lead's users' part, is in owner-report-merged.txt and is not posted. A relative folder is
resolved against PowerShell's location. On exit 3 (nothing new) the three files are removed, so a stale report is
never posted.

.PARAMETER Edition
hourly (the default: since the last report) or daily (since 07:00 UTC the day before, at 07:00).

.PARAMETER AllowEarly
With -Report -Edition daily: run before 07:00 UTC anyway (#2687). Without it that run exits 2 with a message, because
it would report the previous day's window. -Since and the hourly edition are never refused.

.PARAMETER Since
With -Report, the window's start (UTC), instead of the edition's: for a dry run over a chosen day, such as
-Since 2026-11-29T00:00:00Z -Now 2026-11-30T00:00:00Z.

.PARAMETER ExpectedSeats
The seats that should be running (#951, rule 119): any without a running process (seat-memory.ps1's
`-n mailbot.<seat>` match) is printed in SEATS OFFLINE, with when seat-memory last saw it. The default is
the four always-on seats, lead, dev1, review and qa (#1234): the other roles run as sub-agents, so a seat
outside this list that isn't running is never offline. When such a seat still has a board item In
progress or In review but no process, it's printed in STALE SEAT TASKS instead. Not -Seats:
that name is the idle table's list, and PowerShell names ignore case (#835). The check runs only for a
table sweep on this machine (never with -NoBoard or in GitHub Actions), or with -ProcessFile.

.PARAMETER ProcessFile
For the tests: a Win32_Process-shaped JSON list, as seat-memory.ps1 takes (and -SeatStateFile its state).

.PARAMETER WeeklyBudget
Tokens per week for the USAGE row (#2376): usage.ps1's week total, the percent of budget and the pacing step, one line. Without it
usage.ps1 reads MAILCRANE_WEEKLY_TOKEN_BUDGET; with neither, the row shows totals only. A missing SessionRoot says "no transcripts";
a usage.ps1 failure says "USAGE unreadable" and the sweep goes on.

.PARAMETER SessionRoot
The folder of the seats' Claude Code transcripts (#1090). A CONTEXT row names each running seat whose last turn read
over -ContextTokens (300k; input plus cache-creation plus cache-read): the lead restarts it at its next merge boundary. A table sweep reads
~/.claude/projects; with -ProcessFile, only a given -SessionRoot is read.

.PARAMETER NoBus
Don't run bus-watchdog.ps1 (#883). Without it, a table sweep on this machine checks the Synapse bus, restarts
it once when it's down, and prints a BUS row; it's never run with -Json, -Out json or in GitHub Actions.
It also skips board-tasks.ps1 -Apply (#1205), which marks Synapse board tasks done when their PR merged.
board-tasks.ps1 also prints a DUP-TASK row for an issue two open tasks name (#2687); the sweep shows it with the rest of its output.

.PARAMETER Notify
Send the FINDINGS-STALE messages (#2591) in any mode or seat. The lead's live table sweep (DEV_SYNC_SEAT lead, as start-fleet sets it) sends them anyway (not with
-Json, -Report, -NoAlerts, -NoBus, -Out json, PR_SWEEP_GH or in CI), so the lead's plain `pr-sweep.ps1` does: over
30 minutes one direct nudge to the PR's owner seat (dev<n>, docs, qa or spec only), over 90 one alert for the lead
in the alerts channel, each once per PR head, as mailbot.lead through bus-client.ps1's Invoke-Bus (5 s, no retry).
The bus doesn't echo a post to its sender, so the lead reads the alert from history (dev_msg_history) at its next
wake-up, besides the row. The ledger is pr-sweep-findings.json next to pr-sweep-flaky.json (-FindingsLedgerFile for
the tests); a send that failed before it went out is not recorded, so the next sweep tries it again, and after a
bus failure the rest of that sweep's sends wait. Never in GitHub Actions.

.PARAMETER NoNotify
Send no FINDINGS-STALE message, even on a live table sweep or with -Notify; the ledger is not read or written.

.PARAMETER NoDisk
Don't run disk-watch.ps1 (#1067). Without it, a table sweep on this machine checks the free space on the
.worktrees drive: under 50 GB a DISK LOW row (a flag), under 30 GB it also starts disk-sweep -Apply through
heavy.ps1 by itself, and under 10 GB a DISK CRITICAL line for the lead to pass to the maintainer. With -Report the same check runs
after the report (#1525), or one line "disk watch skipped (<reason>)" says why not (-NoDisk, -Json, CI).

.PARAMETER DiskStateFile
For the tests: disk-watch.ps1's -StateFile, so a test never reads or writes the real state in .worktrees.

.PARAMETER GapStateFile
For the tests: where the GAP row (#2640) keeps the time of the last live sweep, instead of
%LOCALAPPDATA%\mailcrane\pr-sweep-last-run-<seat>.json (by DEV_SYNC_SEAT; the user's own file when unset). A fixture feeds a previous time as alertInputs.lastSweep.

.PARAMETER DiskFreeGB
For the tests: the free space disk-watch.ps1 assumes, in GB. Giving it runs the disk check with -Json too.

.PARAMETER NoMemory
Don't check memory (#1971). Without it, a table sweep on this machine prints a MEMORY LOW row when less than
2 GB is available, naming the 5 processes using the most (name, pid, MB): Claude Code stops background
processes (QA's tunnel, dev-mail) when memory runs low. A warning row: it doesn't fail the sweep.

.PARAMETER MemoryFreeMB
For the tests: the available memory the check assumes, in MB. Giving it runs the check with -Json too.

.PARAMETER NoHeavy
Don't run heavy.ps1 -Status (#1210). Without it, a table sweep on this machine prints who holds the heavy slot
and for how long, and a HEAVY-STUCK row (pid and seat) when one job has held it for over 15 minutes, which
fails the sweep.

.PARAMETER HeavyLockFile
For the tests: the heavy lock file heavy.ps1 -Status reads. Giving it runs the heavy check with -Json too,
and the STALLED WAIT check reads the job records beside it.

.PARAMETER SeatStatusFile
The seats' bus statuses, as the lead reads them with dev_sync_status, saved as JSON: an object of seat to
status text ({"mailbot.dev1": "waiting for clippy retry result"}), or a list of {seat, status}. With it,
STALLED WAIT (#1673) flags a seat whose status says it's waiting while its newest heavy job (heavy.ps1's
job record, one per seat and worktree) has no process any more: its result has come and was missed, or
never will. The status must name the job: a word of its command (clippy, test, gradlew) or "heavy", so
"waiting for CI" after a prepush clippy is no stall. Without it, a newest job that didn't end by itself (it died, or was killed or
released, but not stopped or cancelled by its seat: a stop is the usual result of a seat restart, #1686), in the last 6 hours, is flagged instead. A table sweep on this machine runs the check; -HeavyLockFile or -SeatStatusFile runs
it anywhere. Any row fails the sweep.

.PARAMETER NoBoardSync
Don't run schedule-kick.ps1 (#1166). It skips all three checks (board-sync, advisories and the nightly), not only board-sync. Without it, a table sweep on this machine dispatches board-sync.yml,
advisories.yml when GitHub dropped their scheduled runs (a BOARD-SYNC or ADVISORIES row says so), and flags a
missed nightly (NIGHTLY MISSED; it publishes, so it is never dispatched), a FAILING or STUCK workflow, and
exits 1 for them; it's never run with -Json, -Out json, -Report or in GitHub Actions.

.PARAMETER NoBoard
Leave the organisation's project board out of the query (GITHUB_TOKEN can't read it) and so the seat
and board-gap tables, which need it: `seats` and `boardGaps` are empty, not every seat shown idle.

.EXAMPLE
scripts/fleet/pr-sweep.ps1
#>
param(
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $Json,
    [datetime] $Now = [datetime]::UtcNow,
    [ValidateSet('table', 'json')] [string] $Out = 'table',
    [switch] $Report,
    # With -Report: a folder to write the report's two files into (#1271) instead of printing it.
    [string] $ReportDir = '',
    [ValidateSet('hourly', 'daily')] [string] $Edition = 'hourly',
    # With -Report: the window's start, instead of the edition's (a dry run over a chosen day).
    [string] $Since = '',
    # With -Report -Edition daily: run before 07:00 UTC anyway (#2687); the window is then the previous day's.
    [switch] $AllowEarly,
    [switch] $NoBoard,
    # Skip the Synapse bus check (bus-watchdog.ps1, #883). It's skipped anyway with -Json, -Out json and in CI.
    [switch] $NoBus,
    # Skip the disk check (disk-watch.ps1, #1067). It's skipped anyway with -Json, -Out json and in CI.
    [switch] $NoDisk,
    [double] $DiskFreeGB = -1,
    # For the tests: disk-watch.ps1's state file (-StateFile), so a test never touches the real one in .worktrees.
    [string] $DiskStateFile = '',
    # For the tests: the file the GAP check (#2640) keeps the last live sweep's time in, instead of the real one.
    [string] $GapStateFile = '',
    # Skip the memory check (#1971). It's skipped anyway with -Json, -Out json and in CI.
    [switch] $NoMemory,
    [double] $MemoryFreeMB = -1,
    # Skip the heavy slot check (heavy.ps1 -Status, #1210). It's skipped anyway with -Json, -Out json and in CI.
    [switch] $NoHeavy,
    [string] $HeavyLockFile = '',
    # The seats' bus statuses, for STALLED WAIT (#1673).
    [string] $SeatStatusFile = '',
    # Skip the schedule kick (schedule-kick.ps1, #1166). It's skipped anyway with -Json, -Out json, -Report and in CI.
    [switch] $NoBoardSync,
    # Skip the live reads for the ALERTS rows (#2012): the nightly, the flaky issues and QA's tunnel.
    [switch] $NoAlerts,
    [string[]] $ExpectedSeats = @('lead', 'dev1', 'review', 'qa'),
    [string] $ProcessFile,
    [string] $SeatStateFile,
    # Where the seats' Claude Code transcripts are (#1090); the default is ~/.claude/projects, and none with -ProcessFile.
    [string] $SessionRoot,
    # The context size that gets a CONTEXT row; the same default as seat-memory.ps1's -ContextTokens.
    [double] $ContextTokens = 300000,
    # The USAGE row (#2376): usage.ps1's weekly token budget (0 = the env var, else none) and, for the tests, a stand-in script.
    [double] $WeeklyBudget = 0,
    [string] $UsageScript = '',
    # For the tests: the FLAKY step's cache file (#1951); a table sweep otherwise keeps it in .worktrees.
    [string] $FlakyStateFile,
    # MERGE-GROUP FAIL (#3191): a live sweep opens or comments on the failing test's Flaky: issue; with this it only
    # records what it would write and prints it (a read-only dry run).
    [switch] $NoIssueWrites,
    # FINDINGS-STALE messages (#2591): sent by the lead's live table sweep (see .PARAMETER Notify); -Notify sends in any
    # other mode too (the tests), -NoNotify never.
    [switch] $Notify,
    [switch] $NoNotify,
    # For the tests: the FINDINGS-STALE ledger; a sweep otherwise keeps it in .worktrees next to pr-sweep-flaky.json.
    [string] $FindingsLedgerFile
)
$ErrorActionPreference = 'Stop'
$gh = if ($env:PR_SWEEP_GH) { $env:PR_SWEEP_GH } else { 'gh' }
. (Join-Path $PSScriptRoot 'gh-call.ps1')   # Enter-GhUtf8: gh's output is UTF-8 (#2603)

function Invoke-Gh([string[]] $Arguments) {
    # Windows PowerShell turns a native program's stderr into errors; read only stdout and the exit code.
    $ErrorActionPreference = 'Continue'
    $savedEnc = Enter-GhUtf8
    try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $savedEnc }
    if ($code -ne 0) { return $null }
    return ($out -join "`n")
}

$query = @'
query($o: String!, $n: String!, $sq: String!) {
  # Open issues that aren't agent-ready or held, with their last comments, for SPECCED-UNLABELLED (#1076):
  # a search, so an issue specced long ago and not touched since is still seen.
  openIssues: search(query: $sq, type: ISSUE, first: 100) {
    nodes { ... on Issue { number title labels(first: 30) { nodes { name } } comments(last: 20) { nodes { createdAt body author { login } } } } }
  }
  repository(owner: $o, name: $n) {
    mergedPrs: pullRequests(states: MERGED, first: 60, orderBy: {field: UPDATED_AT, direction: DESC}) {
      nodes { number baseRefName body mergedAt }
    }
    closedIssues: issues(states: CLOSED, first: 60, orderBy: {field: UPDATED_AT, direction: DESC}) {
      nodes {
        number title stateReason closedAt
        timelineItems(last: 30, itemTypes: [CLOSED_EVENT, CROSS_REFERENCED_EVENT]) {
          nodes {
            __typename
            ... on ClosedEvent { closer { __typename ... on PullRequest { number merged } ... on Commit { oid } } }
            ... on CrossReferencedEvent { willCloseTarget source { __typename ... on PullRequest { number merged } } }
          }
        }
      }
    }
    # The store's migrations on main, for MIGRATION CLASH (#992, rule 126).
    mainMigrations: object(expression: "main:core/crates/mailcrane-store/migrations") { ... on Tree { entries { name } } }
    readyIssues: issues(states: OPEN, labels: ["agent-ready"], first: 100, orderBy: {field: CREATED_AT, direction: ASC}) {
__READY__
    }
    leadIssues: issues(states: OPEN, labels: ["needs-lead"], first: 50) {
      nodes { number title timelineItems(last: 20, itemTypes: [LABELED_EVENT]) { nodes { ... on LabeledEvent { createdAt label { name } } } } }
    }
    leadPrs: pullRequests(states: OPEN, labels: ["needs-lead"], first: 50) {
      nodes { number title timelineItems(last: 20, itemTypes: [LABELED_EVENT]) { nodes { ... on LabeledEvent { createdAt label { name } } } } }
    }
  }
__BOARD__
}
'@

# The open PRs, a page at a time (#2859): one query for all 100 was over GitHub's resource limit (the estimated node count
# comes from the nested first:/last: sizes), so pr-sweep exited 2. $PrPageSize PRs a page keeps each request's estimate far
# under it; Merge-PrPages follows endCursor up to 100 PRs.
$prPageSize = 20
$prFields = @'
      pageInfo { hasNextPage endCursor }
      nodes {
        number title body isDraft isCrossRepository headRefOid baseRefName mergeable mergeStateStatus updatedAt createdAt
        author { login } editor { login }
        # auto-queue's note on the head, for QUEUE BLOCKED (#2128): the reason a cleared head wasn't queued.
        comments(last: 30) { nodes { createdAt body author { __typename login } } }
        labels(first: 30) { nodes { name } }
        files(first: 100) { totalCount nodes { path changeType } }
        mergeQueueEntry { state position }
        # Unresolved threads' newest comment, for FINDINGS-STALE (#2012).
        reviewThreads(first: 50) { nodes { isResolved comments(last: 10) { nodes { createdAt body } } } }
        timelineItems(last: 20, itemTypes: [REMOVED_FROM_MERGE_QUEUE_EVENT, ADDED_TO_MERGE_QUEUE_EVENT, HEAD_REF_FORCE_PUSHED_EVENT, PULL_REQUEST_COMMIT, READY_FOR_REVIEW_EVENT]) {
          nodes {
            __typename
            # When a draft turned ready, for STAGE-WAIT review (#2129).
            ... on ReadyForReviewEvent { createdAt }
            ... on RemovedFromMergeQueueEvent { createdAt reason }
            ... on AddedToMergeQueueEvent { createdAt }
            ... on HeadRefForcePushedEvent { createdAt }
            ... on PullRequestCommit { commit { committedDate } }
          }
        }
        commits(last: 1) {
          nodes {
            commit {
              committedDate
              # The head's workflow runs, for when it was pushed (Get-PushTime; pushedDate is always null, #1822).
              checkSuites(first: 30) { nodes { workflowRun { createdAt event workflow { name } } } }
              statusCheckRollup {
                contexts(first: 100) {
                  nodes { ... on CheckRun { name status conclusion detailsUrl startedAt completedAt } }
                }
              }
            }
          }
        }
      }
'@
$prPageQuery = "query(`$o: String!, `$n: String!, `$after: String) {`n  repository(owner: `$o, name: `$n) {`n    pullRequests(states: OPEN, first: $prPageSize, after: `$after, orderBy: {field: CREATED_AT, direction: ASC}) {`n$prFields`n    }`n  }`n}"

# The agent-ready issues, a page at a time (#1844): ordering is by sev, so a newer sev 1-3 issue must not
# be cut off past the first 100. Merge-ReadyPages follows endCursor.
$readyFields = @'
      pageInfo { hasNextPage endCursor }
      nodes {
        number title body createdAt milestone { number title } assignees(first: 5) { nodes { login } } labels(first: 30) { nodes { name } }
        timelineItems(last: 20, itemTypes: [LABELED_EVENT]) { nodes { ... on LabeledEvent { createdAt label { name } } } }
      }
'@
$query = $query.Replace('__READY__', $readyFields)
$readyPageQuery = "query(`$o: String!, `$n: String!, `$after: String!) {`n  repository(owner: `$o, name: `$n) {`n    readyIssues: issues(states: OPEN, labels: [`"agent-ready`"], first: 100, after: `$after, orderBy: {field: CREATED_AT, direction: ASC}) {`n$readyFields`n    }`n  }`n}"

# The board's items, a page at a time: it holds more than 100 (181 on 29 Nov), and items past the first
# page were reported as "not on the board" and their Seat and Status were missed. Merge-BoardPages
# follows endCursor.
$boardItems = @'
items(first: 100__AFTER__) {
        pageInfo { hasNextPage endCursor }
        nodes {
          content { __typename ... on Issue { number state } ... on PullRequest { number state } }
          fieldValues(first: 20) {
            nodes { ... on ProjectV2ItemFieldSingleSelectValue { name updatedAt field { ... on ProjectV2SingleSelectField { name } } } }
          }
        }
      }
'@
$boardPart = "  organization(login: `$o) {`n    fleetBoards: projectsV2(first: 20, query: `"Mailcrane fleet`") { nodes { number title closed } }`n    projectV2(number: 1) {`n      $($boardItems.Replace('__AFTER__', ''))`n    }`n  }"
# Without the board (#689's website build reads this with GITHUB_TOKEN, which can't see the project).
$query = $query.Replace('__BOARD__', $(if ($NoBoard) { '' } else { $boardPart }))
# A page of another board by its number (the fleet board), with an optional cursor.
$numberedBoardQuery = "query(`$o: String!, `$pn: Int!, `$after: String) {`n  organization(login: `$o) {`n    projectV2(number: `$pn) {`n      $($boardItems.Replace('__AFTER__', ', after: $after'))`n    }`n  }`n}"
# One further page of the board, after a cursor.
$boardPageQuery = "query(`$o: String!, `$after: String!) {`n  organization(login: `$o) {`n    projectV2(number: 1) {`n      $($boardItems.Replace('__AFTER__', ', after: $after'))`n    }`n  }`n}"

# Marks a board read that stopped early, so dev1 isn't called overdue for an item that wasn't read (#3257).
function Set-BoardPartial($Data) { $Data | Add-Member -NotePropertyName boardPartial -NotePropertyValue $true -Force }

# The fleet board's items, every page (#1015): pipeline work moved off project 1, and the seat and
# board-gap signals read both boards. $FetchPage takes the board's number and a cursor ('' for the first
# page) and returns that page's `items` (pageInfo and nodes), or $null. Its items join $Data's project
# items, so the rest of the sweep reads one list. No fleet board (by title, board-route.ps1): nothing.
function Add-FleetBoardItems($Data, [scriptblock] $FetchPage, [int] $MaxPages = 20) {
    $org = $Data.data.organization
    if (-not $org -or -not $org.projectV2) { return }
    $fleet = @($org.fleetBoards.nodes | Where-Object { $_ -and $_.title -eq $FleetBoardTitle -and -not $_.closed }) | Select-Object -First 1
    if (-not $fleet) { return }
    $all = @($org.projectV2.items.nodes)
    $cursor = ''
    for ($i = 0; $i -lt $MaxPages; $i++) {
        $page = & $FetchPage ([int]$fleet.number) $cursor
        if (-not $page) { Set-BoardPartial $Data; break }
        $all += @($page.nodes)
        if (-not $page.pageInfo -or -not $page.pageInfo.hasNextPage -or -not $page.pageInfo.endCursor) { break }
        $cursor = "$($page.pageInfo.endCursor)"
    }
    $org.projectV2.items.nodes = $all
}

# Appends the board's further pages to $Data's items. $FetchPage takes a cursor and returns that page's
# `items` object (pageInfo and nodes), or $null when it can't be read. Pure but for $FetchPage, so the
# tests can call it. At most $MaxPages more pages (2,000 items in all).
function Merge-BoardPages($Data, [scriptblock] $FetchPage, [int] $MaxPages = 19) {
    $items = $Data.data.organization.projectV2.items
    if (-not $items) { return }
    $all = @($items.nodes)
    $page = $items.pageInfo
    for ($i = 0; $i -lt $MaxPages -and $page -and $page.hasNextPage -and $page.endCursor; $i++) {
        $next = & $FetchPage "$($page.endCursor)"
        if (-not $next) { Set-BoardPartial $Data; break }
        $all += @($next.nodes)
        $page = $next.pageInfo
    }
    $items.nodes = $all
}

# Appends the agent-ready issues' further pages to $Data's readyIssues, like Merge-BoardPages. $FetchPage
# takes a cursor and returns that page's `readyIssues` object (pageInfo and nodes), or $null. The last
# page's pageInfo stays on readyIssues, so a list still cut off ($MaxPages reached, a page unreadable) shows.
function Merge-ReadyPages($Data, [scriptblock] $FetchPage, [int] $MaxPages = 9) {
    $ready = $Data.data.repository.readyIssues
    if (-not $ready) { return }
    $all = @($ready.nodes)
    $page = $ready.pageInfo
    for ($i = 0; $i -lt $MaxPages -and $page -and $page.hasNextPage -and $page.endCursor; $i++) {
        $next = & $FetchPage "$($page.endCursor)"
        if (-not $next) { break }
        $all += @($next.nodes)
        $page = $next.pageInfo
    }
    $ready.nodes = $all
    if ($ready.PSObject.Properties['pageInfo']) { $ready.pageInfo = $page }
}

# The open PRs (#2859): `$FetchPage` takes a cursor ('' for the first page) and returns that page's `pullRequests`
# object (pageInfo and nodes), or $null. The result is set on the repository as `pullRequests`, as the single
# query used to give it; $null for the first page means no PRs could be read, and the caller stops. Up to
# $MaxPages pages (100 PRs at 20 a page, #1844's limit for PRs): a list cut off there keeps the last pageInfo.
function Merge-PrPages($Data, [scriptblock] $FetchPage, [int] $MaxPages = 5) {
    if (-not $Data.data -or -not $Data.data.repository) { return $false }
    $first = & $FetchPage ''
    if (-not $first) { return $false }
    $all = @($first.nodes)
    $page = $first.pageInfo
    for ($i = 1; $i -lt $MaxPages -and $page -and $page.hasNextPage -and $page.endCursor; $i++) {
        $next = & $FetchPage "$($page.endCursor)"
        if (-not $next) { return $false }
        $all += @($next.nodes)
        $page = $next.pageInfo
    }
    $prs = [pscustomobject]@{ pageInfo = $page; nodes = $all }
    $Data.data.repository | Add-Member -NotePropertyName pullRequests -NotePropertyValue $prs -Force
    return $true
}

# The severity of an issue from its labels (#1844): 1-5 from exactly `sev:1`..`sev:5` (case-insensitive;
# `sev:6`, `sev:10` and `severity:2` don't count), the lowest when there are several, $null when unrated.
# A label is a hint for the lead's dispatch, not authority: nothing here dispatches.
function Get-Sev($Labels) {
    $found = @(foreach ($l in @($Labels)) { if ("$l" -match '^(?i)sev:([1-5])$') { [int]$Matches[1] } })
    if ($found.Count -eq 0) { return $null }
    return ($found | Measure-Object -Minimum).Minimum
}

# The milestone's number, for sorting (a title like "v10" doesn't sort as text); an issue without one sorts last.
function Get-MilestoneNumber($Issue) {
    if ($Issue.milestone -and $Issue.milestone.number) { return [int]$Issue.milestone.number }
    return [int]::MaxValue
}

# The first failed step of the run behind a check, as "job > step", or $null (#681).
# The failed step of the job named $JobName in the run $DetailsUrl links to (any build job's when no name is
# given; never a helper job's, #1125).
function Get-FirstFailedStep([string] $DetailsUrl, [string] $JobName = '') {
    if ($Json) { return $null }
    if ($DetailsUrl -notmatch '/actions/runs/(\d+)') { return $null }
    # Filtered here, not with --jq: Windows PowerShell mangles the quotes in a jq argument.
    $raw = Invoke-Gh @('api', "repos/$Repo/actions/runs/$($Matches[1])/jobs?filter=latest")
    if (-not $raw) { return $null }
    foreach ($job in ($raw | ConvertFrom-Json).jobs) {
        if ($JobName) { if ("$($job.name)" -ne $JobName) { continue } } elseif (Test-CiHelperJob "$($job.name)") { continue }
        foreach ($step in $job.steps) {
            if ($step.conclusion -eq 'failure') { return "$($job.name) > $($step.name)" }
        }
    }
    return $null
}

# When the head reached GitHub, as @{ At (UTC); Kind }, or $null. GitHub always returns Commit.pushedDate as
# null now, so the commit times it fell back to were only commit times: a commit made an hour before its push
# looked an hour old (#1822). A real push time, Kind 'push', is the later of the newest force push and the
# head's first `CI` run (event pull_request: opened, synchronize or reopened) created since the PR was
# opened, which the push created; a re-run keeps its run's creation time, and a run made for an earlier PR
# on the same commit doesn't count. Without such a run (none yet, or no CI), the newest commit time, Kind
# 'commit', unless a force push is newer: an older force push is never taken for the new head's push.
function Get-PushTime($Pr) {
    $force = @($Pr.timelineItems.nodes) | Where-Object { $_ -and $_.__typename -eq 'HeadRefForcePushedEvent' -and $_.createdAt } |
            ForEach-Object { ([datetime]$_.createdAt).ToUniversalTime() } | Sort-Object | Select-Object -Last 1
    $opened = if ($Pr.createdAt) { ([datetime]$Pr.createdAt).ToUniversalTime() } else { [datetime]::MinValue }
    $head = (@($Pr.commits.nodes) | Select-Object -First 1).commit
    $ciRun = $null
    if ($head -and $head.checkSuites) {
        $ciRun = $head.checkSuites.nodes | Where-Object { $_ -and $_.workflowRun -and $_.workflowRun.createdAt -and
                "$($_.workflowRun.event)" -eq 'pull_request' -and "$($_.workflowRun.workflow.name)" -eq 'CI' } |
                ForEach-Object { ([datetime]$_.workflowRun.createdAt).ToUniversalTime() } | Where-Object { $_ -ge $opened } |
                Sort-Object | Select-Object -First 1
    }
    if ($ciRun) { return @{ At = (@($ciRun, $force) | Where-Object { $_ } | Sort-Object | Select-Object -Last 1); Kind = 'push' } }
    $commits = @()
    foreach ($t in @($Pr.timelineItems.nodes)) {
        if ($t -and $t.__typename -eq 'PullRequestCommit' -and $t.commit.committedDate) { $commits += ([datetime]$t.commit.committedDate).ToUniversalTime() }
    }
    if ($head -and $head.committedDate) { $commits += ([datetime]$head.committedDate).ToUniversalTime() }
    $commit = $commits | Sort-Object | Select-Object -Last 1
    if ($force -and (-not $commit -or $force -ge $commit)) { return @{ At = $force; Kind = 'push' } }
    if ($commit) { return @{ At = $commit; Kind = 'commit' } }
    return $null
}
# The rows and their flags, from the GraphQL answer. Pure, so the tests can call it.
# $ClearedOf answers when review cleared a PR's head (a time, or $true/$false where the time isn't known):
# live, it's #700's Get-ReviewClearance (the mailbot-review/cleared commit status, which only a writer can
# set; rule 96). $QaOf answers whether QA passed the head: live, Get-QaPass (mailbot-qa/passed, #762).
# Never comment text.
$QaStallMinutes = 20
$UnqueuedMinutes = 10
# $FindingsOf and $QaFindingsOf (#1822) answer review's or QA's findings on a PR's head (Get-ReviewFindings,
# Get-QaFindingsState, or a fixture's), or $null; either may answer @{ AnsweredAt } for findings answered
# without a push (findings.ps1 -Answered), which hands the PR back (restarting the QA-STALL clock, and STAGE-WAIT
# review's, #2129). Each is asked only for a PR it decides: ready, green and not cleared
# (review's), or cleared without a QA pass (QA's), so a draft, red, queued or cleared PR costs no call.
function Get-SweepRows($Data, [datetime] $At, [scriptblock] $ClearedOf, [scriptblock] $QaOf = $null,
        [scriptblock] $FindingsOf = $null, [scriptblock] $QaFindingsOf = $null, [scriptblock] $HeadRunsOf = $null, [scriptblock] $CiWorkflowOf = $null) {
    $rows = @()
    foreach ($pr in $Data.data.repository.pullRequests.nodes) {
        $labels = @($pr.labels.nodes | ForEach-Object { $_.name })
        $flags = @()
        $notes = @()

        $conflict = $pr.mergeable -eq 'CONFLICTING' -or $pr.mergeStateStatus -eq 'DIRTY'
        if ($conflict) { $flags += 'CONFLICT' }

        $commit = ($pr.commits.nodes | Select-Object -First 1).commit
        $checks = @()
        if ($commit -and $commit.statusCheckRollup) {
            $checks = @($commit.statusCheckRollup.contexts.nodes | Where-Object { $_.name })
        }
        # A rollup ci-ok counts only from ci.yml ($CiWorkflowOf, #2531), as in merge.ps1: others are dropped, and a failed
        # lookup drops them all and skips the head-runs read, so the PR reads as not green, never as green.
        $ciLookupFailed = $false
        if ($CiWorkflowOf) {
            $rollupCi = @($checks | Where-Object { $_.name -eq 'ci-ok' })
            if ($rollupCi.Count -gt 0) {
                $fromCi = & $CiWorkflowOf $rollupCi
                if ($null -eq $fromCi) { $ciLookupFailed = $true }
                $checks = @(@($checks | Where-Object { $_.name -ne 'ci-ok' }) + $(if ($null -ne $fromCi) { @($fromCi) } else { @() }))
            }
        }
        # A dispatched run (workflow_dispatch, #2441) is not in the rollup. Only for a ready PR whose rollup has no ci-ok at
        # all are the head's own check runs read ($HeadRunsOf), exactly when merge.ps1 reads them: a rollup ci-ok decides
        # alone, so both agree. A failed read leaves the rollup's view.
        if ($HeadRunsOf -and -not $ciLookupFailed -and -not $pr.isDraft -and $pr.headRefOid -and -not ($checks | Where-Object { $_.name -eq 'ci-ok' })) {
            $headRuns = & $HeadRunsOf "$($pr.headRefOid)"
            if ($null -ne $headRuns) { $checks = @(Merge-CiRuns $checks @($headRuns)) }
        }
        # The newest ci-ok run (#968), not whichever the API lists last.
        $ciOk = Select-NewestRun @($checks | Where-Object { $_.name -eq 'ci-ok' })
        $ci = 'none'
        if ($ciOk) {
            if ($ciOk.status -ne 'COMPLETED') { $ci = 'running' }
            elseif ($ciOk.conclusion -eq 'SUCCESS') { $ci = 'green' }
            else {
                # #1119: a run fast-fail cancelled still failed if one of its jobs did; the flag names that job,
                # not ci-ok. A run cancelled with no failed job (superseded, or by hand) is CI-CANCELLED.
                $runChecks = @($checks | Where-Object { "$($_.detailsUrl)" -match '/actions/runs/(\d+)' -and "$($ciOk.detailsUrl)" -match "/actions/runs/$($Matches[1])/" })
                # No check of ci-ok's own run found: judge by ci-ok alone, never by older runs' checks.
                if ($runChecks.Count -eq 0) { $runChecks = @($ciOk) }
                # The newest check per job name (a re-run lists the earlier attempt's checks too), as merge.ps1 does.
                $runChecks = @($runChecks | Group-Object { "$($_.name)" } | ForEach-Object { Select-NewestRun @($_.Group) })
                # The jobs decide, not ci-ok's conclusion: it runs with if: always(), so a cancelled run's ci-ok
                # ends FAILURE (review, #1125).
                $outcome = Get-CiRunOutcome '' $runChecks
                if ($outcome -eq 'cancelled') {
                    $ci = 'cancelled'
                    $flags += 'CI-CANCELLED'
                } else {
                    $ci = 'red'
                    # In brackets first: the helper returns its list as one object, which Where-Object would see whole.
                    $failedJob = @((Select-CiFailedJobs '' $runChecks)) | Where-Object { "$($_.name)" -ne 'ci-ok' } | Select-Object -First 1
                    $step = if ($failedJob) { Get-FirstFailedStep "$($failedJob.detailsUrl)" "$($failedJob.name)" } else { Get-FirstFailedStep "$($ciOk.detailsUrl)" }
                    if (-not $step -and $failedJob) { $step = "$($failedJob.name)" }
                    $flags += if ($step) { "CI-FAIL ($step)" } else { 'CI-FAIL' }
                }
            }
        } elseif ($checks.Count -gt 0) {
            $ci = 'running'
        }
        $findings = $null
        $push = Get-PushTime $pr
        $pushedAt = if ($push) { $push.At } else { $null }
        if ($checks.Count -eq 0 -and $pushedAt -and ($At - $pushedAt).TotalMinutes -gt 5) { $flags += 'NO-CI' }

        # Removed from the queue after the last time it was added, with no push since: ejected.
        $queueEvents = @($pr.timelineItems.nodes | Where-Object { $_.__typename -in 'AddedToMergeQueueEvent', 'RemovedFromMergeQueueEvent' } |
                Sort-Object { [datetime]$_.createdAt })
        $lastQueue = $queueEvents | Select-Object -Last 1
        $queued = [bool]$pr.mergeQueueEntry
        if (-not $queued -and $lastQueue -and $lastQueue.__typename -eq 'RemovedFromMergeQueueEvent' -and
            (-not $pushedAt -or ([datetime]$lastQueue.createdAt).ToUniversalTime() -gt $pushedAt) -and $lastQueue.reason -ne 'merged') {
            $when = ([datetime]$lastQueue.createdAt).ToUniversalTime().ToString('HH:mm')
            $flags += "QUEUE-EJECTED ($($lastQueue.reason) at $when UTC)"
            $ejected = $true
        } else {
            $ejected = $false
        }

        $clearance = & $ClearedOf $pr
        $cleared = [bool]$clearance
        $clearedAt = if ($clearance -is [datetime]) { $clearance.ToUniversalTime() } else { $null }
        # A file list cut short that couldn't be read in full (Expand-PrFiles, #2436) counts as touching android/: a QA wait
        # shows, the safe direction.
        $android = [bool]($pr.files.nodes | Where-Object { $_.path -like 'android/*' }) -or [bool]$pr.filesCut
        # QA's pass is its status on this head (#762); a label alone doesn't count.
        # $QaOf may answer with the pass's time (Get-QaPass's At, or a fixture's), which UNQUEUED counts from.
        $qa = if ($QaOf) { & $QaOf $pr } else { $null }
        $qaPassed = [bool]$qa
        # When QA's findings on this head were answered without a push (set below, for a PR waiting on QA).
        $qaAnsweredAt = $null
        $reviewAnsweredAt = $null
        $qaAt = if ($qa -is [datetime]) { $qa.ToUniversalTime() } elseif ($qa -is [hashtable] -and $qa.At) { ([datetime]$qa.At).ToUniversalTime() } else { $null }
        $qaDone = -not $android -or $qaPassed
        $wip = $labels -contains 'wip' -or $labels -contains 'hold'

        $waiting = if ($queued) { 'queue' }
            elseif ($conflict -or $ci -in 'red', 'cancelled' -or $ejected) { 'owner' }
            elseif ($wip) { 'owner (wip)' }
            elseif ($ci -eq 'running' -or $ci -eq 'none') { if ($pr.isDraft) { 'CI (draft)' } else { 'CI' } }
            elseif ($pr.isDraft) { 'owner (draft)' }
            elseif (-not $cleared) {
                # Review's findings on this head: the owner's turn until a push leaves them behind, or a clearance.
                # Answered without a push (findings.ps1 -Answered): review's turn again from that time.
                $findings = if ($FindingsOf) { & $FindingsOf $pr } else { $null }
                $answeredAt = if ($findings -is [hashtable] -and $findings.AnsweredAt) { ([datetime]$findings.AnsweredAt).ToUniversalTime() } else { $null }
                if ($findings -and -not $answeredAt) { 'owner (findings)' } else { $reviewAnsweredAt = $answeredAt; 'review' }
            }
            elseif (-not $qaDone) {
                # QA's findings on this head (qa-pass.ps1 -Fail): the owner's turn, not QA's, so no QA-STALL.
                # Answered without a push (findings.ps1 -Qa -Answered): QA's turn again from that time.
                $findings = if ($QaFindingsOf) { & $QaFindingsOf $pr } else { $null }
                $answeredAt = if ($findings -is [hashtable] -and $findings.AnsweredAt) { ([datetime]$findings.AnsweredAt).ToUniversalTime() } else { $null }
                if ($findings -and -not $answeredAt) { 'owner (QA findings)' } else { $qaAnsweredAt = $answeredAt; 'QA' }
            }
            else { 'lead' }
        if ($waiting -eq 'lead') { $flags += 'READY-TO-QUEUE' }
        $greenAt = if ($ciOk -and $ciOk.completedAt) { ([datetime]$ciOk.completedAt).ToUniversalTime() } else { $null }

        # #951 (rule 120): ready to queue (cleared, green, QA done, not draft or held) but still outside the
        # merge queue over $UnqueuedMinutes minutes after the last of those came true.
        if ($waiting -eq 'lead') {
            $readySince = @($clearedAt, $greenAt, $qaAt | Where-Object { $_ }) | Sort-Object | Select-Object -Last 1
            if ($readySince) {
                $waitedQueue = [int]($At - $readySince).TotalMinutes
                if ($waitedQueue -gt $UnqueuedMinutes) { $flags += "UNQUEUED ($waitedQueue min)" }
            }
        }

        # Rule 118 (#946): cleared and green, but QA hasn't passed this head for over $QaStallMinutes minutes,
        # from whichever came later. Without a known clearance time, the green ci-ok alone starts it. QA findings
        # answered without a push hand the PR back to QA then, so that time counts too (review of #1837).
        if ($waiting -eq 'QA') {
            $since = @($clearedAt, $greenAt, $qaAnsweredAt | Where-Object { $_ }) | Sort-Object | Select-Object -Last 1
            if ($since) {
                $waited = [int]($At - $since).TotalMinutes
                if ($waited -gt $QaStallMinutes) { $flags += "QA-STALL ($waited min)" }
            }
        }

        $idle = [int]($At - ([datetime]$pr.updatedAt).ToUniversalTime()).TotalMinutes
        if ($idle -gt 60 -and $waiting -notin 'queue', 'owner (wip)') { $flags += 'IDLE' }

        # For the STAGE-WAIT rows (#2129): when it turned ready (the newest ReadyForReviewEvent, or when it was
        # opened when the timeline no longer holds one), and when the findings it waits on were set.
        $readyEvent = @($pr.timelineItems.nodes) | Where-Object { $_ -and $_.__typename -eq 'ReadyForReviewEvent' -and $_.createdAt } |
                ForEach-Object { ([datetime]$_.createdAt).ToUniversalTime() } | Sort-Object | Select-Object -Last 1
        $readyAt = if ($readyEvent) { $readyEvent } elseif ($pr.createdAt) { ([datetime]$pr.createdAt).ToUniversalTime() } else { $null }
        $findingsAt = if ($waiting -in 'owner (findings)', 'owner (QA findings)' -and $findings -is [hashtable] -and $findings.At) { ([datetime]$findings.At).ToUniversalTime() } else { $null }

        if ($cleared) { $notes += 'cleared' }
        if ($android) { $notes += if ($qaDone) { 'QA passed' } else { 'needs QA' } }
        if ($findings -is [hashtable] -and "$($findings.Description)") { $notes += "$($findings.Description)" }
        $rows += [pscustomobject]@{
            PR = $pr.number
            Title = if ($pr.title.Length -gt 44) { $pr.title.Substring(0, 43) + '...' } else { $pr.title }
            Merge = "$($pr.mergeStateStatus)".ToLowerInvariant()
            CI = $ci
            Notes = $notes -join ', '
            Waiting = $waiting
            Idle = $idle
            Flags = $flags -join '; '
            # Not in the table; for -Out json (#852).
            Base = "$($pr.baseRefName)"
            Draft = [bool]$pr.isDraft
            Cleared = $cleared
            # Not in the table; for the idle-seat signals (#929).
            PushedAt = $pushedAt
            # 'push' for a real push time, 'commit' when only the commit time is known (#1822).
            PushSource = if ($push) { $push.Kind } else { $null }
            # Not in the table; for QUEUE BLOCKED and STAGE-WAIT (#2128, #2129).
            ClearedAt = $clearedAt
            GreenAt = $greenAt
            ReadyAt = $readyAt
            ReadySource = if ($readyEvent) { 'ready' } elseif ($readyAt) { 'opened' } else { $null }
            FindingsAt = $findingsAt
            ReviewAnsweredAt = $reviewAnsweredAt
        }
    }
    return , $rows
}

# Lanes (rule 90), in one table so a lane change is one edit here. The first rule an issue matches gives
# the seats that may take it; an issue no rule matches has no lane and is never suggested. Since #1234
# every dev lane is dev1's (it runs up to two mailcrane-dev sub-agents), and fleet scripts and docs are
# the lead's (it spawns a mailcrane-docs sub-agent for them).
$Lanes = @(
    @{ Seats = @('dev1'); Rule = 'crypto'; Match = { param($i) $i.Labels -contains 'security' -and "$($i.Title) $($i.Body)" -match '(?i)openpgp|s/mime|\bsmime\b|\bpgp\b' } },
    @{ Seats = @('dev1'); Rule = 'CI YAML or Gradle'; Match = { param($i) $i.Labels -contains 'area:ci' -and "$($i.Body)" -match '\.github/workflows/|\.gradle\b|gradle\.kts|gradle\.properties' } },
    @{ Seats = @('lead'); Rule = 'fleet scripts and docs'; Match = { param($i) $i.Labels -contains 'area:docs' -or ($i.Labels -contains 'area:ci' -and "$($i.Body)" -match 'scripts/fleet/') } },
    @{ Seats = @('dev1'); Rule = 'android'; Match = { param($i) $i.Labels -contains 'area:android' } }
)
# The seats the idle table always judges: the ones with lanes, and qa.
$Seats = @('dev1', 'lead', 'qa')
# Seats outside the defaults that have an idle signal (#1234): judged only while one runs as a seat of
# its own, and never given a suggestion, since no lane names them.
$OptionalSeats = @('dev2', 'dev3', 'docs')
# The lead's sub-agents (#1234), which sign their PRs with their own role (`Owner: mailbot.docs`), so the
# board gives their items that Seat while no such process ever runs. Never stale. dev1's sub-agents sign
# `Owner: mailbot.dev1`, so an item on dev2 or dev3 is still work a closed seat left behind.
$LeadSubAgentSeats = @('docs', 'spec', 'coach')
# An issue with one of these labels is never suggested.
$NotNow = @('blocked', 'needs-human', 'post-1.0', 'needs-lead')

# File paths named in free text (an issue's spec), as overlap.ps1 reads them (#647).
function Get-PathsIn([string] $Text) {
    $found = [regex]::Matches($Text, '(?<![\w/.-])(?:[\w.-]+/)*[\w-][\w.-]*\.(?:kts?|rs|sql|ya?ml|md|ps1|sh|xml|toml|json|py|eml)\b')
    return @($found | ForEach-Object { $_.Value.TrimStart('./') } | Sort-Object -Unique)
}

# A board item's single-select field, by name.
function Get-BoardField($Item, [string] $Name) {
    foreach ($v in $Item.fieldValues.nodes) { if ($v.field.name -eq $Name) { return "$($v.name)" } }
    return $null
}

# What shows each seat at work (rule 114, #929): from GitHub and the board only, never from check-in text
# or comments (rule 96). A seat is busy when it has a board item In progress or In review (QA: in QA), a
# push to one of its open PRs in the last $PushWindow minutes, or an open PR waiting on it (a held `wip`
# PR doesn't count). A PR's seat is its board item's Seat field or, failing that, the `Owner: mailbot.<seat>`
# line in a body the fleet account wrote and last edited. Activity on a PR with neither is listed as
# 'unattributed', so an idle call that may be wrong is visible. Returns @{ Busy = seat -> reasons;
# LastPush = seat -> @{ Pr; At; Verb ('pushed', or 'committed' when only the commit time is known) }; Unattributed = PR numbers }.
$PushWindow = 20
$OwnerLine = '(?im)^\s*Owner:\s*mailbot\.(dev\d+|docs|qa)\b'
function Get-PrSeat($Pr, [hashtable] $BoardSeat, [string] $Fleet) {
    $n = [int]$Pr.number
    if ($BoardSeat.ContainsKey($n)) { return $BoardSeat[$n] }
    if (-not "$Fleet".Trim() -or "$($Pr.author.login)" -ne $Fleet) { return $null }
    if ($Pr.editor -and "$($Pr.editor.login)" -and "$($Pr.editor.login)" -ne $Fleet) { return $null }
    if (("$($Pr.body)").TrimStart([char]0xFEFF) -match $OwnerLine) { return $Matches[1] }
    return $null
}
function Get-SeatSignals($Data, $PrRows, [datetime] $At, [string] $Fleet = '') {
    $items = @($Data.data.organization.projectV2.items.nodes | Where-Object { $_.content.state -eq 'OPEN' })
    $busy = @{}
    $lastPush = @{}
    $seatOf = @{}
    $unattributed = @()
    $add = { param($s, $why) if (-not $busy.ContainsKey($s)) { $busy[$s] = @() }; $busy[$s] += $why }
    foreach ($it in $items) {
        $seat = Get-BoardField $it 'Seat'
        $status = Get-BoardField $it 'Status'
        if (-not $seat) { continue }
        $seatOf[[int]$it.content.number] = $seat
        $working = if ($seat -eq 'qa') { $status -eq 'QA' } else { $status -in 'In progress', 'In review' }
        if ($working) { & $add $seat "#$($it.content.number) $status" }
    }
    $prSeat = @{}
    foreach ($pr in @($Data.data.repository.pullRequests.nodes)) {
        $s = Get-PrSeat $pr $seatOf $Fleet
        if ($s) { $prSeat[[int]$pr.number] = $s }
    }
    foreach ($r in @($PrRows)) {
        if ($r.Waiting -eq 'QA') { & $add 'qa' "#$($r.PR) waits for QA" }
        $seat = if ($prSeat.ContainsKey([int]$r.PR)) { $prSeat[[int]$r.PR] } else { $seatOf[[int]$r.PR] }
        if (-not $seat) {
            if ($r.PushedAt -and ($At - ([datetime]$r.PushedAt).ToUniversalTime()).TotalMinutes -le $PushWindow) { $unattributed += [int]$r.PR }
            continue
        }
        if ($r.PushedAt) {
            $when = ([datetime]$r.PushedAt).ToUniversalTime()
            # Only a commit time known (no CI run yet, #1822): say so, not "pushed".
            $verb = if ("$($r.PushSource)" -eq 'commit') { 'committed' } else { 'pushed' }
            if (-not $lastPush.ContainsKey($seat) -or $when -gt $lastPush[$seat].At) { $lastPush[$seat] = @{ Pr = $r.PR; At = $when; Verb = $verb } }
            if (($At - $when).TotalMinutes -le $PushWindow) { & $add $seat "#$($r.PR) $verb $($when.ToString('HH:mm'))" }
        }
        if ("$($r.Waiting)" -like 'owner*' -and $r.Waiting -ne 'owner (wip)') { & $add $seat "#$($r.PR) waits on it ($($r.Waiting))" }
    }
    return @{ Busy = $busy; LastPush = $lastPush; Unattributed = $unattributed; PrSeat = $prSeat }
}

# The git common dir, or '' outside a repository. `2>$null` under Stop is an error in Windows PowerShell 5.1 (#1289).
function Get-GitCommonDir {
    $ErrorActionPreference = 'Continue'
    $dir = & git rev-parse --path-format=absolute --git-common-dir 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $dir) { return '' }
    return "$dir"
}

# seat-memory.ps1's state file, from git's common directory (forward slashes, as git prints it): the main
# checkout's .worktrees\seat-memory.json, or '' when there's no repository (#951).
function Get-SeatStateFile([string] $CommonDir) {
    if (-not "$CommonDir".Trim()) { return '' }
    $parent = Split-Path ("$CommonDir".Trim() -replace '/', '\') -Parent
    if (-not $parent) { return '' }
    return (Join-Path $parent '.worktrees\seat-memory.json')
}

# Why a seat counts as idle, for its row: no task, no recent push (with the last one), nothing waiting.
function Get-IdleEvidence([string] $Seat, $Signals) {
    $push = $Signals.LastPush[$Seat]
    $last = if (-not $push) { 'no open PR on the board' }
        elseif ("$($push.Verb)" -eq 'committed') { "last commit #$($push.Pr) at $($push.At.ToString('HH:mm')), push time unknown" }
        else { "last push #$($push.Pr) at $($push.At.ToString('HH:mm'))" }
    if ($Seat -eq 'qa') { return "no PR in QA or waiting for QA" }
    $why = "no task in progress, no push in $PushWindow min ($last), nothing waiting on it"
    # Recent pushes nobody's seat claims: this seat may be behind one (no board Seat, no Owner line).
    if (@($Signals.Unattributed).Count -gt 0) { $why += "; unattributed recent push: #$(@($Signals.Unattributed) -join ', #')" }
    return $why
}

# Idle seats and, for each idle seat with a lane, the next item it could take (#738). From the board's
# Seat and Status fields (project write), the PR rows and issue labels (triage); never comment text
# (rule 96). $Extra: running seats outside $Seats (from $OptionalSeats) to judge too (#1234).
function Get-SeatRows($Data, $PrRows = @(), $At = [datetime]::UtcNow, [string] $Fleet = '', [string[]] $Extra = @()) {
    $repo = $Data.data.repository
    $items = @($Data.data.organization.projectV2.items.nodes | Where-Object { $_.content.state -eq 'OPEN' })
    $signals = Get-SeatSignals $Data $PrRows ([datetime]$At) $Fleet
    $busy = $signals.Busy
    $onBoard = @{}
    foreach ($it in $items) {
        $status = Get-BoardField $it 'Status'
        if ($status -in 'In progress', 'In review', 'QA') { $onBoard[[int]$it.content.number] = $status }
    }
    # Open fleet PRs' files: path -> PR numbers.
    $byFile = @{}
    foreach ($pr in $repo.pullRequests.nodes) {
        if (@($pr.labels.nodes | ForEach-Object { $_.name }) -notcontains 'fleet') { continue }
        foreach ($f in $pr.files.nodes) {
            if (-not $byFile.ContainsKey($f.path)) { $byFile[$f.path] = @() }
            $byFile[$f.path] += [int]$pr.number
        }
    }
    $candidates = @(foreach ($i in $repo.readyIssues.nodes) {
            $labels = @($i.labels.nodes | ForEach-Object { $_.name })
            [pscustomobject]@{ Number = [int]$i.number; Title = "$($i.title)"; Body = "$($i.body)"; Labels = $labels
                Assigned = @($i.assignees.nodes).Count -gt 0; Sev = (Get-Sev $labels); Milestone = (Get-MilestoneNumber $i)
                Created = if ($i.createdAt) { ([datetime]$i.createdAt).ToUniversalTime() } else { [datetime]::MaxValue } }
        })
    # Sev 1-3 only, sev first, then the lowest milestone, then the oldest (#1844): sev 4-5 and unrated are never a Next.
    $candidates = @($candidates | Where-Object { $null -ne $_.Sev -and $_.Sev -le 3 } |
            Sort-Object @{ Expression = 'Sev' }, @{ Expression = 'Milestone' }, @{ Expression = 'Created' }, @{ Expression = 'Number' })
    $taken = @{}
    $rows = @()
    foreach ($seat in @(@($Seats) + @($Extra | Where-Object { $_ -and $_ -notin $Seats }))) {
        if ($busy.ContainsKey($seat)) { continue }
        $evidence = Get-IdleEvidence $seat $signals
        if ($seat -eq 'qa') { $rows += [pscustomobject]@{ Seat = $seat; Next = '-'; Why = 'idle'; Evidence = $evidence }; continue }
        if (-not @($Lanes | Where-Object { $_.Seats -contains $seat })) {
            $rows += [pscustomobject]@{ Seat = $seat; Next = '-'; Why = 'not a default seat: no lane, dispatch goes to dev1 or the lead'; Evidence = $evidence }
            continue
        }
        $next = $null
        $skipped = @()
        foreach ($c in $candidates) {
            if ($taken[$c.Number] -or $c.Assigned -or $onBoard.ContainsKey($c.Number)) { continue }
            if (@($c.Labels | Where-Object { $_ -in $NotNow }).Count -gt 0) { continue }
            $lane = $Lanes | Where-Object { & $_.Match $c } | Select-Object -First 1
            if (-not $lane -or $lane.Seats -notcontains $seat) { continue }
            $hits = @()
            foreach ($path in (Get-PathsIn $c.Body)) {
                foreach ($f in $byFile.Keys) {
                    if ($f -eq $path -or (-not $path.Contains('/') -and $f.EndsWith("/$path"))) { $hits += "#$($byFile[$f][0]) ($f)" }
                }
            }
            if ($hits.Count -gt 0) { $skipped += "#$($c.Number) overlaps $($hits[0])"; continue }
            $next = $c
            break
        }
        if ($next) {
            $taken[$next.Number] = $true
            $why = "highest-severity free item (sev:$($next.Sev)) in lane '$(($Lanes | Where-Object { & $_.Match $next } | Select-Object -First 1).Rule)'"
            if ($skipped.Count -gt 0) { $why += "; skipped $($skipped -join ', ')" }
            $title = if ($next.Title.Length -gt 60) { $next.Title.Substring(0, 59) + '...' } else { $next.Title }
            $rows += [pscustomobject]@{ Seat = $seat; Next = "#$($next.Number) $title"; Why = $why; Evidence = $evidence }
        } else {
            $why = 'nothing free in its lane'
            if ($skipped.Count -gt 0) { $why += "; skipped $($skipped -join ', ')" }
            $rows += [pscustomobject]@{ Seat = $seat; Next = '-'; Why = $why; Evidence = $evidence }
        }
    }
    return , $rows
}

# STALE SEAT TASKS (#1234): a seat outside -ExpectedSeats that has a board item In progress or In review
# but no running process. Not a missing seat, since it isn't expected; the item is what's stale (a seat
# closed, or work left from before the sub-agent model). From the board (project write), never comment
# text (rule 96). Board-only Seat values with no process (windows, human) are left out.
function Get-StaleSeatTasks($Data, [string[]] $Expected, [string[]] $Running) {
    $rows = @()
    foreach ($it in @($Data.data.organization.projectV2.items.nodes | Where-Object { $_.content.state -eq 'OPEN' })) {
        $seat = Get-BoardField $it 'Seat'
        $status = Get-BoardField $it 'Status'
        if (-not $seat -or $seat -in $Expected -or $seat -in $Running -or $seat -in $LeadSubAgentSeats) { continue }
        if ($seat -notin (@($OptionalSeats) + @('spec', 'coach', 'review', 'lead', 'dev1', 'qa'))) { continue }
        $working = if ($seat -eq 'qa') { $status -eq 'QA' } else { $status -in 'In progress', 'In review' }
        if ($working) { $rows += [pscustomobject]@{ Seat = $seat; Item = "#$($it.content.number)"; Status = $status } }
    }
    return , $rows
}

# STALLED WAIT (#1673): a seat waiting on a background heavy job that has died. On 5 Dec dev1's status read
# "waiting for clippy retry result" for about 6 hours after its job had gone, and its PR sat red. From
# heavy.ps1's job records, the newest per seat and worktree (dev1's sub-agents share its seat): its
# process gone (by pid and start time, so a reused id doesn't count) while the seat's status says it's
# waiting on it (the status names a word of its command, or "heavy"). With no statuses, a job that didn't
# end by itself (no end recorded, or killed or released; not stopped, which a seat restart also leaves, #1686), in
# the last 6 hours, is flagged instead. $IsAlive takes a record and says whether its process is still the
# recorded one.
function Get-StalledWaits($Records, $Statuses, [datetime] $At, [scriptblock] $IsAlive) {
    $rows = @()
    $newest = @{}
    foreach ($r in @($Records)) {
        if (-not $r -or -not $r.seat) { continue }
        $key = "$($r.seat)|$($r.dir)"
        if (-not $newest.ContainsKey($key) -or [long]$r.sinceTicks -gt [long]$newest[$key].sinceTicks) { $newest[$key] = $r }
    }
    foreach ($r in @($newest.Values | Sort-Object { [long]$_.sinceTicks })) {
        if (& $IsAlive $r) { continue }
        $since = [DateTime]::new([long]$r.sinceTicks, [DateTimeKind]::Utc)
        $minutes = [int][Math]::Floor(($At - $since).TotalMinutes)
        $exit = "$($r.exit)"
        $died = ($null -eq $r.endedTicks) -or $exit -in 'killed', 'released'
        $how = if ($null -eq $r.endedTicks) { 'died before it ended' }
        elseif ($exit -match '^-?\d+$') { "ended (exit $exit)" }
        else { "was $exit" }
        $status = $null
        if ($null -ne $Statuses) {
            $short = "$($r.seat)" -replace '^mailbot\.', ''
            foreach ($k in @("$($r.seat)", "mailbot.$short", $short)) {
                if ($Statuses.ContainsKey($k)) { $status = "$($Statuses[$k])"; break }
            }
            # Waiting, and on this job: its status names a word of the command (clippy, test, gradlew),
            # or the heavy job itself. "Waiting for CI" after a prepush clippy that ended is no stall.
            if ($status -notmatch '(?i)\bwait') { continue }
            $words = @([regex]::Matches("$($r.command)", '[A-Za-z][A-Za-z-]{3,}') | ForEach-Object { $_.Value } |
                    Where-Object { $_ -notmatch '^(?i)(powershell|bypass|noprofile|executionpolicy|command|file|cargo|exe|workspace|targets|features|release|locked)$' }) + @('heavy')
            $named = $false
            foreach ($w in $words) { if ($status -match ('(?i)\b' + [regex]::Escape($w))) { $named = $true; break } }
            if (-not $named) { continue }
        } elseif (-not $died -or $minutes -gt 360) { continue }
        $rows += [pscustomobject]@{
            Seat = "$($r.seat)"; Pid = [int]$r.pid; Command = "$($r.command)"; Dir = "$($r.dir)"; Minutes = $minutes
            How = $how; Status = $status
        }
    }
    return , $rows
}

# The seats' statuses from -SeatStatusFile: seat -> text. An object of seat to status, or a list of
# {seat, status}; $null with no file.
function Read-SeatStatuses([string] $Path) {
    if (-not $Path) { return $null }
    $raw = Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json
    $map = @{}
    if ($raw -is [array]) {
        foreach ($e in $raw) { if ($e.seat) { $map["$($e.seat)"] = "$($e.status)" } }
    } else {
        foreach ($p in $raw.PSObject.Properties) { $map[$p.Name] = "$($p.Value)" }
    }
    return $map
}

# BOARD-GAP (interim, until the board is set automatically): an open fleet PR whose linked issue (its
# "Closes #N", the author's own field) isn't on the board, or has no Seat or Status there. Each row
# gives the project-sync.ps1 line to run; the seat is the lead's to fill in.
function Get-BoardGaps($Data) {
    $fields = @{}
    foreach ($it in $Data.data.organization.projectV2.items.nodes) {
        $fields[[int]$it.content.number] = @{ Seat = (Get-BoardField $it 'Seat'); Status = (Get-BoardField $it 'Status') }
    }
    $rows = @()
    foreach ($pr in $Data.data.repository.pullRequests.nodes) {
        if (@($pr.labels.nodes | ForEach-Object { $_.name }) -notcontains 'fleet') { continue }
        $status = if ($pr.isDraft) { 'In progress' } else { 'In review' }
        foreach ($n in (Get-ClosedRefs "$($pr.body)")) {
            $f = $fields[[int]$n]
            $missing = if (-not $f) { 'not on the board' } elseif (-not $f.Seat -and -not $f.Status) { 'no Seat or Status' } elseif (-not $f.Seat) { 'no Seat' } elseif (-not $f.Status) { 'no Status' } else { $null }
            if (-not $missing) { continue }
            $rows += [pscustomobject]@{ Issue = $n; PR = $pr.number; Missing = $missing
                Fix = "scripts/fleet/project-sync.ps1 -Item $n -Status '$status' -Seat <seat>" }
        }
    }
    return , $rows
}

# Decisions waiting on the lead (rule 98): every open issue or PR labelled needs-lead, with its age
# since the label went on and the seat that asked (its board item's Seat), oldest first.
# DECISION-STALE over 15 minutes.
function Get-DecisionRows($Data, [datetime] $At) {
    $repo = $Data.data.repository
    $seatOf = @{}
    foreach ($it in $Data.data.organization.projectV2.items.nodes) {
        $seat = Get-BoardField $it 'Seat'
        if ($seat) { $seatOf[[int]$it.content.number] = $seat }
    }
    $rows = @()
    foreach ($node in @($repo.leadIssues.nodes) + @($repo.leadPrs.nodes)) {
        if (-not $node) { continue }
        $labelled = @($node.timelineItems.nodes | Where-Object { $_.label.name -eq 'needs-lead' } |
                ForEach-Object { ([datetime]$_.createdAt).ToUniversalTime() } | Sort-Object) | Select-Object -Last 1
        $age = if ($labelled) { [int]($At - $labelled).TotalMinutes } else { -1 }
        $seat = if ($seatOf.ContainsKey([int]$node.number)) { $seatOf[[int]$node.number] } else { '?' }
        $flag = if ($age -gt 15) { 'DECISION-STALE' } else { '' }
        $alert = if ($flag) { "alerts: a decision has waited $age min on #$($node.number) ($($node.title)), asked by $seat (rule 98)" } else { '' }
        $rows += [pscustomobject]@{ Item = $node.number; Age = $age; Seat = $seat; Title = "$($node.title)"; Flag = $flag; Alert = $alert }
    }
    return , @($rows | Sort-Object Age -Descending)
}

# The issue numbers a PR body closes with a keyword (Closes/Fixes/Resolves #N, in this repository).
function Get-ClosedRefs([string] $Body) {
    @([regex]::Matches($Body, '(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+#(\d+)') | ForEach-Object { [int]$_.Groups[1].Value }) |
        Select-Object -Unique
}

# Issues whose state disagrees with the merged work (#716). Read-only: #727 acts on them.
# - ISSUE-OPEN-AFTER-MERGE: a merged PR into a base other than main (website, a stacked parent) closes
#   the issue with a keyword, but the issue is still open: GitHub closes issues only for the default base.
# - ISSUE-CLOSED-WITHOUT-FIX: closed as completed in the last 7 days while the PRs meant to close it
#   (GitHub's closing links) are all unmerged, and no merged PR or commit closed it. An issue closed by
#   hand with no linked PR (a measurement, a decision) isn't flagged.
# $StateOf maps an issue number to 'OPEN', 'CLOSED' or $null (unknown or a PR).
function Get-IssueRows($Data, [datetime] $At, [scriptblock] $StateOf) {
    $repo = $Data.data.repository
    $rows = @()
    $merged = @($repo.mergedPrs.nodes)
    $seen = @{}
    foreach ($pr in $merged) {
        if ($pr.baseRefName -eq 'main') { continue }
        foreach ($n in (Get-ClosedRefs "$($pr.body)")) {
            if ($seen.ContainsKey($n)) { continue }
            $seen[$n] = $true
            if ((& $StateOf $n) -eq 'OPEN') {
                $rows += [pscustomobject]@{ Issue = $n; Flag = 'ISSUE-OPEN-AFTER-MERGE'; Detail = "#$($pr.number) merged into $($pr.baseRefName) and closes it" }
            }
        }
    }
    $fixedByPr = @{}
    foreach ($pr in $merged) { foreach ($n in (Get-ClosedRefs "$($pr.body)")) { $fixedByPr[$n] = $pr.number } }
    foreach ($issue in $repo.closedIssues.nodes) {
        if ($issue.stateReason -ne 'COMPLETED' -or -not $issue.closedAt) { continue }
        if (($At - ([datetime]$issue.closedAt).ToUniversalTime()).TotalDays -gt 7) { continue }
        $events = @($issue.timelineItems.nodes)
        $closer = (@($events | Where-Object { $_.__typename -eq 'ClosedEvent' }) | Select-Object -Last 1).closer
        if ($closer -and $closer.__typename -eq 'Commit') { continue }
        if ($closer -and $closer.__typename -eq 'PullRequest' -and $closer.merged) { continue }
        if ($fixedByPr.ContainsKey([int]$issue.number)) { continue }
        $linked = @($events | Where-Object { $_.__typename -eq 'CrossReferencedEvent' -and $_.willCloseTarget -and $_.source.__typename -eq 'PullRequest' })
        if ($closer -and $closer.__typename -eq 'PullRequest') { $linked += [pscustomobject]@{ source = $closer } }
        if ($linked.Count -eq 0) { continue }
        if (@($linked | Where-Object { $_.source.merged }).Count -gt 0) { continue }
        $prs = (@($linked | ForEach-Object { "#$($_.source.number)" }) | Select-Object -Unique) -join ', '
        $how = "closed, but $prs, meant to close it, isn't merged"
        $rows += [pscustomobject]@{ Issue = $issue.number; Flag = 'ISSUE-CLOSED-WITHOUT-FIX'; Detail = $how }
    }
    return , $rows
}


# The marker spec puts in a finished spec comment (#1076); the older form, a comment opening with
# "**mailbot.spec: spec", counts too.
. (Join-Path $PSScriptRoot 'spec-text.ps1')   # $SpecMarker, Test-SpecText and Get-HoldingDecline

# Rows for issues and board tasks the lifecycle has dropped (#1076). Rule 96: only data that needs write
# access counts, so a spec comment counts only from $Fleet (the fleet's account) and a PR names an issue only
# if $Fleet opened it; with $Fleet unknown (a fixture without it), nothing from text counts.
# - SPECCED-UNLABELLED: an open issue with a spec comment over 2 hours old and no agent-ready label, nor a
#   label that holds it on purpose ($NotNow, wontfix, duplicate), so no seat can take it. A lead comment
#   with the declined marker, newer than the last full spec, holds it too (#3256; a drift note doesn't undo one). Only
#   the last 20 comments are read, so a decline with 20 newer ones is missed and the row returns; label-ready.ps1 reads all;
# - READY-UNDISPATCHED: agent-ready for over 6 hours (by the label's own event; the issue's age when that
#   isn't known), not held, not claimed (a claim assigns it), with no open fleet PR naming it (Closes, Fixes,
#   Resolves or Part of, lists included) and no board item In progress or In review; sev 1-3 only, sev
#   first, then the lowest milestone, then the oldest (#1844), pipeline (area:ci) items marked;
# - READY-HELD-SEV: one row counting the sev 4-5 ready issues held back; UNRATED: one row per ready issue
#   with no sev:1-5 label (never suggested);
# - STALE-TASK: a board item not Done whose issue is closed or whose PR merged or closed, once per number.
# Without the board (-NoBoard), READY-UNDISPATCHED and STALE-TASK aren't reported: they'd be wrong.
function Get-LifecycleRows($Data, [datetime] $At, [string] $Fleet = '') {
    $repo = $Data.data.repository
    $rows = @()
    $held = @($NotNow) + @('wontfix', 'duplicate')
    $labelsOf = { param($i) @($i.labels.nodes | ForEach-Object { "$($_.name)" }) }
    $isHeld = { param($labels) @($labels | Where-Object { $_ -in $held }).Count -gt 0 }
    foreach ($issue in @($Data.data.openIssues.nodes)) {
        if (-not $issue -or -not $issue.number) { continue }
        $labels = & $labelsOf $issue
        if ($labels -contains 'agent-ready' -or (& $isHeld $labels)) { continue }
        $spec = @($issue.comments.nodes | Where-Object {
                $body = "$($_.body)"
                $Fleet -and "$($_.author.login)" -eq $Fleet -and (Test-SpecText $body)
            } | Sort-Object { [datetime]$_.createdAt } | Select-Object -Last 1)
        if ($spec.Count -eq 0) { continue }
        if (Get-HoldingDecline $issue.comments.nodes $Fleet) { continue }
        $hours = ($At - ([datetime]$spec[0].createdAt).ToUniversalTime()).TotalHours
        if ($hours -le 2) { continue }
        $rows += [pscustomobject]@{ Issue = [int]$issue.number; Flag = 'SPECCED-UNLABELLED'
            Detail = "specced $([int][math]::Floor($hours)) h ago, not agent-ready: scripts/fleet/label-ready.ps1 $($issue.number)" }
    }
    $board = $Data.data.organization.projectV2
    if (-not $board) { return $rows }
    $named = @{}
    foreach ($pr in @($repo.pullRequests.nodes)) {
        if (-not $Fleet -or "$($pr.author.login)" -ne $Fleet) { continue }
        foreach ($m in [regex]::Matches("$($pr.body)", '(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?|part of)\s*:?\s*(#\d+(?:(?:\s*,\s*|\s+and\s+|\s*,\s*and\s+)#\d+)*)')) {
            foreach ($ref in [regex]::Matches($m.Groups[1].Value, '#(\d+)')) { $named[[int]$ref.Groups[1].Value] = [int]$pr.number }
        }
    }
    $items = @($board.items.nodes | Where-Object { $_ -and $_.content })
    $working = @{}
    foreach ($it in $items) {
        $status = Get-BoardField $it 'Status'
        if ($status -in 'In progress', 'In review' -and $it.content.state -eq 'OPEN') { $working[[int]$it.content.number] = $true }
    }
    $ready = @()
    $heldSev = @()
    $unrated = @()
    foreach ($issue in @($repo.readyIssues.nodes)) {
        if (-not $issue) { continue }
        $n = [int]$issue.number
        $labels = & $labelsOf $issue
        if ((& $isHeld $labels) -or @($issue.assignees.nodes).Count -gt 0) { continue }
        if ($named.ContainsKey($n) -or $working.ContainsKey($n)) { continue }
        $labelled = @($issue.timelineItems.nodes | Where-Object { "$($_.label.name)" -eq 'agent-ready' } |
            ForEach-Object { ([datetime]$_.createdAt).ToUniversalTime() } | Sort-Object | Select-Object -Last 1)
        $since = if ($labelled.Count -gt 0) { $labelled[0] } else { ([datetime]$issue.createdAt).ToUniversalTime() }
        $hours = ($At - $since).TotalHours
        if ($hours -le 6) { continue }
        $sev = Get-Sev $labels
        if ($null -eq $sev) {
            $unrated += [pscustomobject]@{ Issue = $n; Flag = 'UNRATED'; Detail = 'agent-ready with no sev:1-5 label: the lead rates it' }
            continue
        }
        if ($sev -ge 4) { $heldSev += $n; continue }
        $ready += [pscustomobject]@{ Sev = $sev; Milestone = (Get-MilestoneNumber $issue); Hours = $hours; Row = [pscustomobject]@{
                Issue = $n; Flag = 'READY-UNDISPATCHED'
                Detail = "agent-ready $([int][math]::Floor($hours)) h, sev:$sev, no PR, no seat$(if ($labels -contains 'area:ci') { ' (pipeline lane)' })$(if ($labels -contains 'bug') { ', a bug' })" } }
    }
    # #1844: sev 1 first, then the lowest milestone (none last), then the oldest. A bug no longer outranks a lower sev.
    $rows += @($ready | Sort-Object @{ Expression = 'Sev' }, @{ Expression = 'Milestone' }, @{ Expression = 'Hours'; Descending = $true } | ForEach-Object { $_.Row })
    $cut = [bool]($repo.readyIssues.pageInfo -and $repo.readyIssues.pageInfo.hasNextPage)
    if ($heldSev.Count -gt 0) {
        $rows += [pscustomobject]@{ Issue = [int]($heldSev | Measure-Object -Minimum).Minimum; Flag = 'READY-HELD-SEV'
            Detail = "$($heldSev.Count) more agent-ready issues are sev 4-5 and held until after alpha" }
    }
    if ($cut) {
        $rows += [pscustomobject]@{ Issue = 0; Flag = 'READY-TRUNCATED'; Detail = 'the list of ready issues is cut off (too many or a page unreadable), so more may be missing' }
    }
    $rows += @($unrated | Sort-Object Issue)
    $reported = @{}
    foreach ($it in $items) {
        $status = Get-BoardField $it 'Status'
        if (-not $status -or $status -eq 'Done') { continue }
        $state = "$($it.content.state)"
        if ($state -notin 'CLOSED', 'MERGED') { continue }
        $n = [int]$it.content.number
        if ($reported.ContainsKey($n)) { continue }
        $reported[$n] = $true
        $what = if ($it.content.__typename -eq 'PullRequest') { "PR $($state.ToLowerInvariant())" } else { 'issue closed' }
        $rows += [pscustomobject]@{ Issue = $n; Flag = 'STALE-TASK'; Detail = "board task still '$status', but the $what" }
    }
    $rows
}

# When a seat's board items last changed Status, in UTC, or $null: the newest `updatedAt` of the Status value itself (an
# issue's or PR's updatedAt moves with comments and not with Status). A closed item counts: its move to Done is a change.
function Get-LastStatusChange($Data, [string] $Seat) {
    $times = @(foreach ($it in @($Data.data.organization.projectV2.items.nodes | Where-Object { $_ })) {
            if ((Get-BoardField $it 'Seat') -ne $Seat) { continue }
            foreach ($v in @($it.fieldValues.nodes)) { if ($v.field.name -eq 'Status') { ConvertTo-WakeTime $v.updatedAt } }
        })
    return $times | Where-Object { $_ } | Sort-Object | Select-Object -Last 1
}

# OVERDUE-WAKE (#3257): the always-on seats whose wake-gate state says their next wake-up was due before now. A missing or
# unreadable state, or one with no due time, gives no row: a restarted seat has none.
function Get-OverdueWakeRows([string] $Dir, [datetime] $At, [string] $Self, $Data, [bool] $BoardRead, [string[]] $Expected = $WakeSeats) {
    $want = @($Expected | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() })
    foreach ($seat in @($WakeSeats | Where-Object { $_ -in $want })) {
        if ($seat -eq ($Self -replace '^mailbot\.', '')) { continue }
        # dev1 skips the gate while it works on an issue, so its time lapses then; without the board that can't be told.
        if ($seat -eq 'dev1' -and (-not $BoardRead -or @(Get-InProgressSeatTasks $Data @('dev1')).Count -gt 0)) { continue }
        $due = Get-WakeDue (Read-WakeState (Join-Path $Dir "wake-gate-$seat.json"))
        if ($null -eq $due) { continue }
        # An item that has just left In progress: dev1 gets the usual time from then to run the gate again.
        if ($seat -eq 'dev1') {
            $changed = Get-LastStatusChange $Data $seat
            if ($changed -and $changed.AddMinutes($WakeDueMinutes) -gt $due) { $due = $changed.AddMinutes($WakeDueMinutes) }
        }
        if ($due -ge $At) { continue }
        [pscustomobject]@{ Issue = 0; Flag = 'OVERDUE-WAKE'
            Detail = "mailbot.$seat should have woken $([int][math]::Floor(($At - $due).TotalMinutes)) min ago (wake-gate state)" }
    }
}

# The owner report's figures and layout (#1070), and one definition of a failed CI run (#1119).
. (Join-Path $PSScriptRoot 'owner-report.ps1')
. (Join-Path $PSScriptRoot 'escape-hatches.ps1')   # qa-pass -Force and forced prepush counts for -Report (#2291)
. (Join-Path $PSScriptRoot 'ci-outcome.ps1')

# A JSON list from gh as separate items: Windows PowerShell's ConvertFrom-Json passes a whole array down
# the pipeline as one object, so filters would see one item with array-valued fields.
function ConvertFrom-JsonList($Raw) {
    if (-not $Raw) { return , @() }
    return , @(($Raw | ConvertFrom-Json) | ForEach-Object { $_ })
}


# A PR's files past the first 100 (#2436): the query lists 100 and its totalCount, so for a PR with more the full list is
# read once per sweep ($FilesOf, called with the PR's node, answers Resolve-PrFiles' result or $null) and replaces the
# nodes, so the android/ check, the clash map and the migration check all see every file. The REST list has `status`:
# added, renamed and copied map to the ADDED, RENAMED and COPIED the migration check compares; a renamed file's old path
# is a node too (changeType RENAMED_FROM), so a move out of android/ still counts as touching it. When the read fails
# or comes back short the PR keeps its first 100 and gets filesCut: android/ is assumed, and the report says the clash
# check is incomplete. A PR of 100 files or fewer, or a missing totalCount (an older fixture), makes no call.
function Expand-PrFiles($Data, [scriptblock] $FilesOf) {
    foreach ($pr in @($Data.data.repository.pullRequests.nodes)) {
        $nodes = @($pr.files.nodes)
        $total = if ($null -ne $pr.files -and $null -ne $pr.files.PSObject.Properties['totalCount']) { [int]$pr.files.totalCount } else { $nodes.Count }
        if ($total -le $nodes.Count) { continue }
        $resolved = & $FilesOf $pr
        if ($resolved -and $resolved.Full) {
            $full = New-Object System.Collections.Generic.List[object]
            for ($i = 0; $i -lt @($resolved.Files).Count; $i++) {
                $status = if ($i -lt @($resolved.Statuses).Count) { "$(@($resolved.Statuses)[$i])".ToUpperInvariant() } else { '' }
                # GraphQL calls a deleted file DELETED, REST `removed`.
                if ($status -eq 'REMOVED') { $status = 'DELETED' }
                $full.Add([pscustomobject]@{ path = "$(@($resolved.Files)[$i])"; changeType = $status })
            }
            foreach ($old in @($resolved.Previous)) { $full.Add([pscustomobject]@{ path = "$old"; changeType = 'RENAMED_FROM' }) }
            $pr.files.nodes = $full.ToArray()
        } else {
            Add-Member -InputObject $pr -NotePropertyName filesCut -NotePropertyValue $true -Force
        }
    }
}

# MIGRATION CLASH (#992, rule 126): open PRs' new store migrations against main's and each other's, as
# one plan, so following one row can't cause another clash. The unbroken run of numbers after main's
# highest stays as it is (for a number added more than once, the oldest PR's first file keeps it); every
# other new file (a duplicate, a number already on main, or one past a gap) takes the next free number
# after that run, in PR order. One row per file to renumber: Number (its own, 4 digits), PRs, Detail.
# Added, renamed and copied files count (a fixture without changeType counts as added); drafts count too.
# When main's migrations can't be read, nothing is checked: a missing list isn't evidence of a clash.
$MigrationDir = 'core/crates/mailcrane-store/migrations/'
function Get-MigrationNumber([string] $Name) {
    if ($Name -match '^(\d+)_[^/]*\.sql$') { return [int]$Matches[1] }
    return $null
}
function Get-MigrationClashes($Data) {
    $repo = $Data.data.repository
    $onMain = @(@($repo.mainMigrations.entries) | ForEach-Object { Get-MigrationNumber "$($_.name)" } | Where-Object { $null -ne $_ })
    if ($onMain.Count -eq 0) { return , @() }
    # An int: Measure-Object gives a double, and 33.0 isn't the hashtable key 33.
    $highest = [int]($onMain | Measure-Object -Maximum).Maximum
    $adds = @(@(foreach ($pr in @($repo.pullRequests.nodes)) {
            foreach ($f in @($pr.files.nodes)) {
                $path = "$($f.path)"
                if (-not $path.StartsWith($MigrationDir)) { continue }
                if ("$($f.changeType)" -and "$($f.changeType)" -notin 'ADDED', 'RENAMED', 'COPIED') { continue }
                $file = $path.Substring($MigrationDir.Length)
                $n = Get-MigrationNumber $file
                if ($null -ne $n) { [pscustomobject]@{ Pr = [int]$pr.number; Number = [int]$n; File = $file } }
            }
        }) | Sort-Object Number, Pr, File)
    $rows = @()
    if ($adds.Count -eq 0) { return , $rows }
    $fmt = { param($n) '{0:D4}' -f [int]$n }
    # The run that stays: highest+1, highest+2, ... while some file has that number.
    $keeper = @{}
    $next = $highest + 1
    while ($true) {
        $first = @($adds | Where-Object { $_.Number -eq $next }) | Select-Object -First 1
        if (-not $first) { break }
        $keeper[$next] = $first
        $next++
    }
    $movers = @($adds | Where-Object { -not ($keeper.ContainsKey($_.Number) -and [object]::ReferenceEquals($keeper[$_.Number], $_)) } | Sort-Object Pr, Number, File)
    foreach ($m in $movers) {
        $why = if ($m.Number -le $highest) { "already on main (its highest is $(& $fmt $highest))" }
            elseif ($keeper.ContainsKey($m.Number)) {
                $k = $keeper[$m.Number]
                if ($k.Pr -eq $m.Pr) { "added twice in #$($m.Pr) ($($k.File) keeps it)" } else { "also added by #$($k.Pr), the older PR, which keeps it" }
            }
            else { "after a gap: main's highest is $(& $fmt $highest) and nothing open adds $(& $fmt ($next))" }
        $prs = if ($keeper.ContainsKey($m.Number) -and $keeper[$m.Number].Pr -ne $m.Pr) { "#$($keeper[$m.Number].Pr), #$($m.Pr)" } else { "#$($m.Pr)" }
        $rows += [pscustomobject]@{ Number = (& $fmt $m.Number); PRs = $prs; Detail = "$($m.File) in #$($m.Pr): $why. Renumber it to $(& $fmt $next), merged after the PRs holding the numbers before it." }
        $next++
    }
    return , $rows
}

# OVERLAP (#2686): the cleared PRs that wait for an older one on the same source file, from the sweep's own rows and the
# file lists it already has (Expand-PrFiles). The rules are pr-overlap.ps1's, as auto-queue.ps1 applies them. A candidate:
# the fleet label, no wip or hold, not a draft, not in the merge queue, cleared at its head, not ejected since, and a file
# list read in full (filesCut: no claim). One row per waiting PR: Number, PRs ("#older, #newer"), Detail.
function Get-OverlapRows($Data, $Rows, [datetime] $At) {
    $byNumber = @{}
    foreach ($r in @($Rows)) { $byNumber[[int]$r.PR] = $r }
    $cands = @()
    foreach ($pr in @($Data.data.repository.pullRequests.nodes)) {
        $n = [int]$pr.number
        $row = $byNumber[$n]
        if (-not $row -or -not $row.Cleared -or $row.Draft -or $pr.mergeQueueEntry -or $pr.filesCut) { continue }
        if ("$($row.Flags)" -match 'QUEUE-EJECTED') { continue }
        # A list still shorter than the PR's file count is incomplete, as a filesCut one: no claim.
        if ($null -ne $pr.files.totalCount -and [int]$pr.files.totalCount -gt @($pr.files.nodes).Count) { continue }
        $names = @($pr.labels.nodes | ForEach-Object { $_.name })
        if ($names -notcontains 'fleet' -or @($names | Where-Object { $_ -in 'wip', 'hold' }).Count -gt 0) { continue }
        $cands += [pscustomobject]@{ Number = $n; Base = "$($pr.baseRefName)"; Paths = @($pr.files.nodes | ForEach-Object { "$($_.path)" }); ClearedAt = $row.ClearedAt }
    }
    $out = @()
    foreach ($o in @(Get-SourceOverlaps $cands $At.ToUniversalTime())) {
        $out += [pscustomobject]@{ Number = "#$($o.Newer)"; PRs = "#$($o.Older), #$($o.Newer)"; Detail = "$($o.File): #$($o.Newer) waits for #$($o.Older), the older cleared PR on this file." }
    }
    return $out
}

. (Join-Path $PSScriptRoot 'review-clearance.ps1')
. (Join-Path $PSScriptRoot 'queued-rules.ps1')   # Resolve-PrFiles (#2436)
. (Join-Path $PSScriptRoot 'pr-overlap.ps1')     # Get-SourceOverlaps, shared with auto-queue.ps1 (#2686)
. (Join-Path $PSScriptRoot 'board-route.ps1')
. (Join-Path $PSScriptRoot 'sweep-flaky.ps1')
. (Join-Path $PSScriptRoot 'bus-client.ps1')     # Invoke-Bus, for -Notify's FINDINGS-STALE messages (#2591)
. (Join-Path $PSScriptRoot 'wake-due.ps1')       # the wake-gate state's due time, for OVERDUE-WAKE (#3257)
. (Join-Path $PSScriptRoot 'sweep-alerts.ps1')   # NIGHTLY-FAILED, FLAKY-UNSPECCED, FINDINGS-STALE, TUNNEL-DOWN (#2012), QUEUE BLOCKED (#2128), STAGE-WAIT (#2129), SEAT-BLOCKED and MAIN PUSH FAILED (#1464)

if ($env:PR_SWEEP_LIB) { return }

if ($Json) {
    $data = Get-Content -Raw -LiteralPath $Json | ConvertFrom-Json
} else {
    $owner, $name = $Repo.Split('/', 2)
    # The query goes in a file: a multi-line argument doesn't survive Windows PowerShell's native calls.
    $queryFile = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($queryFile, $query)
    try {
        $held = (@('agent-ready') + $NotNow + @('wontfix', 'duplicate') | ForEach-Object { "-label:$_" }) -join ' '
        $specSearch = "repo:$Repo is:issue is:open comments:>0 $held"
        $raw = Invoke-Gh @('api', 'graphql', '-F', "query=@$queryFile", '-f', "o=$owner", '-f', "n=$name", '-f', "sq=$specSearch")
    } finally {
        Remove-Item -Force -LiteralPath $queryFile -ErrorAction SilentlyContinue
    }
    if (-not $raw) { Write-Output "pr-sweep: can't read $Repo's pull requests."; exit 2 }
    $data = $raw | ConvertFrom-Json
    # A page of PRs that can't be read stops the sweep, as the single query failing did.
    $prsRead = Merge-PrPages $data {
        param($After)
        $pageFile = [IO.Path]::GetTempFileName()
        [IO.File]::WriteAllText($pageFile, $prPageQuery)
        $vars = @('api', 'graphql', '-F', "query=@$pageFile", '-f', "o=$owner", '-f', "n=$name")
        if ($After) { $vars += @('-f', "after=$After") }
        # A page is tried twice: the sweep makes up to six requests now, and one flaky answer shouldn't lose the run.
        try { $pageRaw = Invoke-Gh $vars; if (-not $pageRaw) { $pageRaw = Invoke-Gh $vars } }
        finally { Remove-Item -Force -LiteralPath $pageFile -ErrorAction SilentlyContinue }
        if (-not $pageRaw) { return $null }
        ($pageRaw | ConvertFrom-Json).data.repository.pullRequests
    }
    if (-not $prsRead) { Write-Output "pr-sweep: can't read $Repo's pull requests."; exit 2 }
    Merge-ReadyPages $data {
        param($After)
        $pageFile = [IO.Path]::GetTempFileName()
        [IO.File]::WriteAllText($pageFile, $readyPageQuery)
        try { $pageRaw = Invoke-Gh @('api', 'graphql', '-F', "query=@$pageFile", '-f', "o=$owner", '-f', "n=$name", '-f', "after=$After") }
        finally { Remove-Item -Force -LiteralPath $pageFile -ErrorAction SilentlyContinue }
        if (-not $pageRaw) { return $null }
        ($pageRaw | ConvertFrom-Json).data.repository.readyIssues
    }
    if (-not $NoBoard) {
        Merge-BoardPages $data {
            param($After)
            $pageFile = [IO.Path]::GetTempFileName()
            [IO.File]::WriteAllText($pageFile, $boardPageQuery)
            try { $pageRaw = Invoke-Gh @('api', 'graphql', '-F', "query=@$pageFile", '-f', "o=$owner", '-f', "after=$After") }
            finally { Remove-Item -Force -LiteralPath $pageFile -ErrorAction SilentlyContinue }
            if (-not $pageRaw) { return $null }
            ($pageRaw | ConvertFrom-Json).data.organization.projectV2.items
        }
        Add-FleetBoardItems $data {
            param($Number, $After)
            $pageFile = [IO.Path]::GetTempFileName()
            [IO.File]::WriteAllText($pageFile, $numberedBoardQuery)
            $vars = @('api', 'graphql', '-F', "query=@$pageFile", '-f', "o=$owner", '-F', "pn=$Number")
            if ($After) { $vars += @('-f', "after=$After") }
            try { $pageRaw = Invoke-Gh $vars }
            finally { Remove-Item -Force -LiteralPath $pageFile -ErrorAction SilentlyContinue }
            if (-not $pageRaw) { return $null }
            ($pageRaw | ConvertFrom-Json).data.organization.projectV2.items
        }
    }
}
# Files past the first 100 (#2436): read in full once per sweep, for the PRs that have more. A fixture has no REST.
Expand-PrFiles $data $(if ($Json) { { param($pr) $null } } else { { param($pr) Resolve-PrFiles $Repo ([int]$pr.number) @($pr.files.nodes | ForEach-Object { "$($_.path)" }) ([int]$pr.files.totalCount) } })
$clearedOf = if ($Json) {
    # A fixture's clearance: its time when given (clearedAt), otherwise clearedAtHead's true or false.
    { param($pr) if ($pr.clearedAt) { [datetime]$pr.clearedAt } else { [bool]$pr.clearedAtHead } }
} else {
    # The fleet's account, which sets review's status: MERGE_FLEET_ACCOUNT, or who gh is signed in as.
    $account = if ($env:MERGE_FLEET_ACCOUNT) { $env:MERGE_FLEET_ACCOUNT } else { "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim() }
    # Without it no clearance can be checked (#830): stop rather than show every PR as uncleared.
    if (-not "$account".Trim()) { Write-Output "pr-sweep: can't tell the fleet's account (set MERGE_FLEET_ACCOUNT or sign gh in)."; exit 2 }
    # One statuses read per head per run (#2073): the four questions share it, a failed read ($null) too.
    # Read-HeadStatuses asks for per_page=100, newest first, and doesn't page: past 100 statuses the oldest
    # fall off, as for every other caller. A failed read is cached on purpose
    # (#2073): the PR shows as not cleared for this run; the next sweep reads again.
    $statusCache = @{}
    $statusesOf = {
        param($head)
        if (-not "$head") { return $null }
        if (-not $statusCache.ContainsKey($head)) { $statusCache[$head] = Read-HeadStatuses $Repo $head }
        , $statusCache[$head]
    }.GetNewClosure()
    { param($pr) $list = & $statusesOf $pr.headRefOid; Get-ReviewClearance $Repo $pr.headRefOid $account -Statuses $list }.GetNewClosure()
}
$qaOf = if ($Json) {
    # A fixture's QA pass: qaPassedAtHead, or (older fixtures) the qa-verified or qa-light label.
    { param($pr) if ($pr.qaPassedAt) { [datetime]$pr.qaPassedAt } else { [bool]$pr.qaPassedAtHead -or @($pr.labels.nodes | Where-Object { $_.name -in 'qa-verified', 'qa-light' }).Count -gt 0 } }
} else {
    { param($pr) $list = & $statusesOf $pr.headRefOid; Get-QaPass $Repo $pr.headRefOid $account -Statuses $list }.GetNewClosure()
}
# Review's and QA's findings on the head (#1822): a fixture's findingsAt / findingsAtHead (findingsAnsweredAt
# for review's answered without a push; qaFindingsAt /
# qaFindingsAtHead, or qaFindingsAnsweredAt for QA's answered without a push), or the fleet account's
# statuses, asked only for the PRs it decides.
$findingsOf = if ($Json) {
    { param($pr) if ($pr.findingsAt) { @{ At = [datetime]$pr.findingsAt; Description = "$($pr.findingsDescription)" } }
        elseif ($pr.findingsAnsweredAt) { @{ AnsweredAt = [datetime]$pr.findingsAnsweredAt } } else { [bool]$pr.findingsAtHead } }
} else {
    # The state, not just open findings: answered ones (@{ AnsweredAt }) date review's turn (#2129).
    { param($pr) $list = & $statusesOf $pr.headRefOid; Get-FindingsState $Repo $pr.headRefOid $account $ReviewFindingsContext $ReviewStatusContext -Statuses $list }.GetNewClosure()
}
$qaFindingsOf = if ($Json) {
    { param($pr) if ($pr.qaFindingsAt) { @{ At = [datetime]$pr.qaFindingsAt; Description = "$($pr.qaFindingsDescription)" } }
        elseif ($pr.qaFindingsAnsweredAt) { @{ AnsweredAt = [datetime]$pr.qaFindingsAnsweredAt } } else { [bool]$pr.qaFindingsAtHead } }
} else {
    { param($pr) $list = & $statusesOf $pr.headRefOid; Get-QaFindingsState $Repo $pr.headRefOid $account -Statuses $list }.GetNewClosure()
}
# A dispatched run's ci-ok (#2441): a fixture has none; a live sweep asks once per head.
$headRunsCache = @{}
$headRunsOf = if ($Json) { { param($sha) @() } } else { { param($sha) if (-not $headRunsCache.ContainsKey($sha)) { $headRunsCache[$sha] = Read-HeadCiRuns $Repo $sha 'ci-ok' }; $headRunsCache[$sha] }.GetNewClosure() }
# The rollup's ci-ok must be ci.yml's (#2531): a fixture has no runs to look up; a live sweep asks once per run id.
$runPathCache = @{}
$ciWorkflowOf = if ($Json) { $null } else { { param($runs) Select-CiWorkflowRuns $Repo $runs $runPathCache }.GetNewClosure() }
$rows = Get-SweepRows $data $Now.ToUniversalTime() $clearedOf $qaOf $findingsOf $qaFindingsOf $headRunsOf $ciWorkflowOf
# The newer PR of an OVERLAP row is waiting, not ready (#2686): auto-queue holds it for the older one, and queueing it by
# hand would put it ahead. Its wait is 'overlap', with no READY-TO-QUEUE or UNQUEUED flag (so no exit code 1 and no
# "run merge.ps1" for the lead); QUEUE BLOCKED and STAGE-WAIT only look at owner, CI and lead waits.
$overlaps = @(Get-OverlapRows $data $rows $Now)
foreach ($o in $overlaps) {
    $newer = [int](("$($o.Number)") -replace '\D', '')
    $older = "$($o.PRs)".Split(',')[0].Trim()
    foreach ($r in @($rows | Where-Object { [int]$_.PR -eq $newer })) {
        if ("$($r.Waiting)" -ne 'lead') { continue }
        $r.Waiting = "overlap ($older)"
        $r.Flags = (@("$($r.Flags)" -split '; ' | Where-Object { $_ -and $_ -ne 'READY-TO-QUEUE' -and $_ -notmatch '^UNQUEUED' }) -join '; ')
    }
}
$flagged = @($rows | Where-Object { $_.Flags })
$stateOf = if ($Json) {
    { param($n) $v = $data.issueStates."$n"; if ($v) { "$v" } else { $null } }
} else {
    {
        param($n)
        $raw = Invoke-Gh @('api', "repos/$Repo/issues/$n")
        if (-not $raw) { return $null }
        $item = $raw | ConvertFrom-Json
        if ($item.pull_request) { return $null }
        return "$($item.state)".ToUpperInvariant()
    }
}
$fleetLogin = if ($Json) { "$env:MERGE_FLEET_ACCOUNT" } else { "$account" }
# Plain assignment: Get-IssueRows ends with `return , $rows`, so @(Get-IssueRows ...) would wrap the whole array
# as one element (an empty list counted as one issue, #1979). Get-LifecycleRows emits its rows plainly.
$issueRows = Get-IssueRows $data $Now.ToUniversalTime() $stateOf
$lifecycleRows = Get-LifecycleRows $data $Now.ToUniversalTime() $fleetLogin
# A test (-Json, PR_SWEEP_GH) reads only the folder it names, never this machine's own state.
$overdueRows = @(if ($env:MAILCRANE_WAKE_DIR -or (-not $Json -and -not $env:PR_SWEEP_GH -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS)) {
        Get-OverdueWakeRows (Get-WakeDir) $Now.ToUniversalTime() "$env:DEV_SYNC_SEAT" $data ([bool](-not $NoBoard -and $data.data.organization.projectV2 -and -not $data.boardPartial)) $ExpectedSeats
    })
$issues = @(@($issueRows) + @($lifecycleRows) + $overdueRows | Where-Object { $_ })
# Rule 119 (#951): expected seats with no running process, from seat-memory.ps1's own functions. Loaded in
# a child scope: dot-sourcing it here would run its param() block in this scope and reset same-named
# variables ($Now, $ProcessFile) to its defaults. It also gives the seats that are running (#1234), so a
# non-default seat is judged in the idle table only while it runs ($null when the list wasn't read).
$offline = @()
$bigContext = @()
$usageRow = $null
$runningSeats = $null
if ($ProcessFile -or (-not $Json -and -not $NoBoard -and -not $env:GITHUB_ACTIONS)) {
    $ExpectedSeats = @($ExpectedSeats | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $stateFile = if ($SeatStateFile) { $SeatStateFile } else { Get-SeatStateFile (Get-GitCommonDir) }
    $contextRoot = if ($SessionRoot) { $SessionRoot } elseif (-not $ProcessFile) { Join-Path $HOME '.claude\projects' } else { $null }
    $procResult = & {
        # Names that seat-memory.ps1's own param() block doesn't use, which the dot-source would reset.
        param($SeatLib, $SeatProcs, $WantSeats, $SeatState, $SeatRoot, $SeatCtxLimit)
        $env:MAILCRANE_SEAT_MEMORY_LIB = '1'
        try { . $SeatLib } finally { Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB -ErrorAction SilentlyContinue }
        $procList = Get-FleetProcessList $SeatProcs
        $missing = @(foreach ($m in (Get-MissingSeats $procList $WantSeats)) {
                $seen = Get-SeatLastSeen $SeatState $m
                [pscustomobject]@{ Seat = $m; LastSeen = if ($seen) { "last seen $($seen.ToString('HH:mm')) UTC $($seen.ToString('yyyy-MM-dd'))" } else { 'not seen by seat-memory' } }
            })
        # Over -ContextTokens of context (#1090), from each running seat's newest transcript. The limit comes in as
        # $SeatCtxLimit: the dot-source above reset $ContextTokens here to seat-memory.ps1's own 300k default.
        $bigOnes = @()
        if ($SeatRoot) {
            foreach ($seat in @(Get-SeatProcesses $procList | ForEach-Object { "$($_.seat)" } | Sort-Object -Unique)) {
                $tokens = Get-SeatContextTokens $SeatRoot $seat
                if ($null -ne $tokens -and $tokens -gt $SeatCtxLimit) { $bigOnes += [pscustomobject]@{ Seat = $seat; Tokens = $tokens } }
            }
        }
        [pscustomobject]@{ Offline = $missing; Running = @(Get-SeatProcesses $procList | ForEach-Object { "$($_.seat)" } | Sort-Object -Unique); Context = $bigOnes }
    } (Join-Path $PSScriptRoot 'seat-memory.ps1') $ProcessFile $ExpectedSeats $stateFile $contextRoot $ContextTokens
    $offline = @($procResult.Offline)
    $runningSeats = @($procResult.Running)
    $bigContext = @($procResult.Context)
    # One USAGE row (#2376): the week's tokens and the pacing step from usage.ps1. Never stops the sweep.
    $usageRow = if (-not $contextRoot) { 'USAGE: no transcripts' } else {
        try {
            $usageCmd = if ($UsageScript) { $UsageScript } else { Join-Path $PSScriptRoot 'usage.ps1' }
            $usageArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $usageCmd, '-SessionRoot', $contextRoot, '-Summary', '-Now', $Now.ToUniversalTime().ToString('o'))
            if ($WeeklyBudget -gt 0) { $usageArgs += @('-WeeklyBudget', "$WeeklyBudget") }
            # A child process of this same host, cut off after 90 s so a stuck read of big transcripts can't stall the sweep
            # (not Start-Job: it failed on the CI runner). Its stdout goes to a temp file, which only this row reads.
            $usageFile = Join-Path ([IO.Path]::GetTempPath()) "usage-row-$PID-$([guid]::NewGuid().ToString('N')).txt"
            # Windows command-line rules (#2380): backslashes before a quote, and a trailing run before the closing quote, are doubled.
            $quoted = @($usageArgs | ForEach-Object { '"' + (("$_" -replace '(\\*)"', '$1$1\"') -replace '(\\+)\z', '$1$1') + '"' }) -join ' '
            $usageProc = Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList $quoted -NoNewWindow -PassThru -RedirectStandardOutput $usageFile
            $null = $usageProc.Handle  # read at once: without it ExitCode comes back empty for a -NoNewWindow child
            $usageRes = $null
            if ($usageProc.WaitForExit(90000)) {
                $usageRes = [pscustomobject]@{ Code = $usageProc.ExitCode; Out = @(Get-Content -LiteralPath $usageFile -ErrorAction SilentlyContinue) }
            } else { try { $usageProc.Kill() } catch { } }
            Remove-Item -LiteralPath $usageFile -Force -ErrorAction SilentlyContinue
            $usageOut = @(if ($usageRes) { $usageRes.Out })
            if (-not $usageRes -or $usageRes.Code -ne 0 -or $usageOut.Count -ne 1 -or "$($usageOut[0])" -notmatch '^USAGE: ') { 'USAGE unreadable' } else { "$($usageOut[0])" }
        } catch { 'USAGE unreadable' }
    }
}
$extraSeats = @(if ($null -ne $runningSeats) { $OptionalSeats | Where-Object { $_ -in $runningSeats } })
$staleTasks = if ($NoBoard -or $null -eq $runningSeats) { @() } else { Get-StaleSeatTasks $data $ExpectedSeats $runningSeats }

$seatRows = if ($NoBoard) { @() } else { Get-SeatRows $data $rows $Now.ToUniversalTime() $fleetLogin $extraSeats }
$signals = if ($NoBoard) { @{ Busy = @{}; Unattributed = @() } } else { Get-SeatSignals $data $rows $Now.ToUniversalTime() $fleetLogin }
$atWork = $signals.Busy
$gaps = if ($NoBoard) { @() } else { Get-BoardGaps $data }
$decisions = Get-DecisionRows $data $Now.ToUniversalTime()
$clashes = Get-MigrationClashes $data
$stale = @($decisions | Where-Object { $_.Flag })

# The #2012 rows. A fixture (-Json) supplies its own inputs in `alertInputs` (nightlyRuns, nightlyFailedJobs,
# openIssues, tunnel); a table sweep on this machine reads them live. Anything else gets no such row. A failed
# read is an "unknown" row, never an error.
$alerts = @()
$alertNow = $Now.ToUniversalTime()
$alertIn = if ($Json) { $data.alertInputs } else { $null }
if ($alertIn -or (-not $NoAlerts -and -not $Report -and -not $Json -and -not $env:PR_SWEEP_GH -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS)) {
    $nightlyRuns = $null; $nightlyJobs = $null; $openIssues = $null; $tunnel = $null; $flakyTruncated = $false
    $mainRuns = $null; $mainJobs = $null; $blockedTasks = @(); $blockedLogs = @{}; $lastSweep = $null
    if ($alertIn) {
        $mainRuns = @()   # a fixture without mainPushRuns has no failed push run to show
        if ($alertIn.PSObject.Properties['nightlyRuns']) { $nightlyRuns = @($alertIn.nightlyRuns) }
        if ($alertIn.PSObject.Properties['nightlyFailedJobs']) { $nightlyJobs = @($alertIn.nightlyFailedJobs) }
        if ($alertIn.PSObject.Properties['openIssues']) { $openIssues = @($alertIn.openIssues) }
        if ($alertIn.PSObject.Properties['mainPushRuns']) { $mainRuns = @($alertIn.mainPushRuns) }
        if ($alertIn.PSObject.Properties['mainPushFailedJobs']) { $mainJobs = @($alertIn.mainPushFailedJobs) }
        if ($alertIn.PSObject.Properties['seatTasks']) { $blockedTasks = @(@($alertIn.seatTasks) | ForEach-Object { [pscustomobject]@{ Seat = "$($_.seat)"; Item = "$($_.item)" } }) }
        if ($alertIn.PSObject.Properties['seatLogs']) {
            foreach ($l in @($alertIn.seatLogs)) {
                $blockedLogs["$($l.seat)"] = [pscustomobject]@{ Found = [bool]$l.found; Modified = $(if ($l.modified) { [datetime]$l.modified } else { $null }); Pending = "$($l.pendingTool)"; Unreadable = [bool]$l.unreadable }
            }
        }
        if ($alertIn.PSObject.Properties['lastSweep'] -and $alertIn.lastSweep) { $lastSweep = ([datetime]$alertIn.lastSweep).ToUniversalTime() }
        if ($alertIn.tunnel) { $tunnel = @{ Down = [bool]$alertIn.tunnel.down; Since = $(if ($alertIn.tunnel.since) { [datetime]$alertIn.tunnel.since } else { $null }) } }
    } else {
        # GAP (#2640): when the last live sweep ran. A hand-run -Now dry run neither reads nor writes it.
        try {
            if (-not $PSBoundParameters.ContainsKey('Now')) {
                $gapFile = if ($GapStateFile) { $GapStateFile } else { Get-SweepGapStatePath (Join-Path $env:LOCALAPPDATA 'mailcrane') "$env:DEV_SYNC_SEAT" }
                $lastSweep = Update-SweepGapState $gapFile $alertNow
            }
        } catch { Write-Warning "pr-sweep: sweep gap check failed: $($_.Exception.Message)"; $lastSweep = $null }
        # Each read has its own try: one failing never wipes another's result. gh reads go through Invoke-Gh
        # (stdout and exit code only); emu.ps1 runs under 'Continue', since a stderr line is an error in 5.1.
        try {
            $nr = Invoke-Gh @('run', 'list', '--repo', $Repo, '--workflow', 'nightly.yml', '--event', 'schedule', '--limit', '5', '--json', 'databaseId,status,conclusion,url,createdAt')
            if ($null -ne $nr) { $nightlyRuns = ConvertFrom-JsonList $nr }
            $latest = @($nightlyRuns | Where-Object { $_ -and "$($_.status)" -eq 'completed' } | Sort-Object { [datetime]$_.createdAt } -Descending | Select-Object -First 1)
            if ($latest.Count -gt 0 -and "$($latest[0].conclusion)" -in 'failure', 'timed_out', 'startup_failure', 'cancelled') {
                try {
                    $jr = Invoke-Gh @('run', 'view', "$($latest[0].databaseId)", '--repo', $Repo, '--json', 'jobs')
                    if ($jr) { $nightlyJobs = @(($jr | ConvertFrom-Json).jobs | Where-Object { "$($_.conclusion)" -eq 'failure' } | ForEach-Object { "$($_.name)" }) }
                } catch { $nightlyJobs = $null }
            }
        } catch { Write-Warning "pr-sweep: nightly read failed: $($_.Exception.Message)"; $nightlyRuns = $null }
        # MAIN PUSH FAILED (#1464): the newest ci.yml push runs on main, and the newest completed one's failing jobs.
        try {
            $mr = Invoke-Gh @('run', 'list', '--repo', $Repo, '--workflow', 'ci.yml', '--branch', 'main', '--event', 'push', '--limit', '5', '--json', 'databaseId,status,conclusion,url,createdAt,headSha')
            if ($null -ne $mr) { $mainRuns = ConvertFrom-JsonList $mr }
            $mainLatest = @($mainRuns | Where-Object { $_ -and "$($_.status)" -eq 'completed' } | Sort-Object { [datetime]$_.createdAt } -Descending | Select-Object -First 1)
            if ($mainLatest.Count -gt 0 -and "$($mainLatest[0].conclusion)" -in 'failure', 'timed_out', 'startup_failure', 'cancelled') {
                try {
                    $mj = Invoke-Gh @('run', 'view', "$($mainLatest[0].databaseId)", '--repo', $Repo, '--json', 'jobs')
                    if ($mj) {
                        $mjobs = @(($mj | ConvertFrom-Json).jobs)
                        $mainJobs = @($mjobs | Where-Object { "$($_.conclusion)" -in 'failure', 'timed_out' } | ForEach-Object { "$($_.name)" })
                        # A run cut off by a timeout shows its jobs as cancelled: name them, marked.
                        if ($mainJobs.Count -eq 0) { $mainJobs = @($mjobs | Where-Object { "$($_.conclusion)" -eq 'cancelled' } | ForEach-Object { "$($_.name) (cancelled)" }) }
                    }
                } catch { $mainJobs = $null }
            }
        } catch { Write-Warning "pr-sweep: main push read failed: $($_.Exception.Message)"; $mainRuns = $null }
        # SEAT-BLOCKED (#1464): each running seat with a board item In progress, and the end of its newest session log.
        try {
            if ($null -ne $runningSeats -and $data.data.organization) {
                $blockedTasks = @(Get-InProgressSeatTasks $data $runningSeats)
                $blockedRoot = if ($SessionRoot) { $SessionRoot } elseif (-not $ProcessFile) { Join-Path $HOME '.claude\projects' } else { $null }
                if (-not $blockedRoot) { $blockedTasks = @() }   # no transcripts to read (-ProcessFile): nothing to judge
                foreach ($bt in $blockedTasks) { $blockedLogs["$($bt.Seat)"] = Read-SeatLogState $blockedRoot "$($bt.Seat)" }
            }
        } catch { Write-Warning "pr-sweep: seat log read failed: $($_.Exception.Message)"; $blockedTasks = @() }
        # Flaky candidates by search (a plain list is newest-first and cut at its limit, and the repo has more
        # open issues than that): two title searches and the label, merged. A search at its limit is flagged.
        try {
            $found = @{}
            $flakyTruncated = $false
            $flakyReads = @(@('--search', 'flaky in:title'), @('--search', 'flake in:title'), @('--label', 'flaky'))
            $flakyGh = { param($ghArgs) Invoke-Gh $ghArgs }
            $flakyRead = Read-FlakyIssueCandidates $flakyGh $Repo $flakyReads
            if ($flakyRead) { $openIssues = @($flakyRead.Issues); $flakyTruncated = $flakyRead.Truncated }
        } catch { Write-Warning "pr-sweep: flaky issue read failed: $($_.Exception.Message)"; $openIssues = $null }
        # QA's tunnel: only once emu.ps1 has a status command (#2011); exit 0 is up. How long it has been down
        # is remembered between sweeps, next to the heavy lock.
        try {
            $emu = Join-Path $PSScriptRoot 'emu.ps1'
            if (Test-EmuHasStatus $emu) {
                $ErrorActionPreference = 'Continue'
                $null = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File $emu status 2>$null
                $isDown = $LASTEXITCODE -ne 0
                $ErrorActionPreference = 'Stop'
                $tunnelSince = Update-TunnelState (Join-Path $env:LOCALAPPDATA 'mailcrane\pr-sweep-tunnel.json') $isDown $alertNow
                $tunnel = @{ Down = $isDown; Since = $tunnelSince }
            }
        } catch { $ErrorActionPreference = 'Stop'; Write-Warning "pr-sweep: tunnel check failed: $($_.Exception.Message)"; $tunnel = $null }
    }
    $alerts += @(Get-NightlyRows $nightlyRuns $nightlyJobs)
    $alerts += @(Get-GapRows $lastSweep $alertNow)
    $alerts += @(Get-FlakyRows $openIssues $alertNow $NotNow $flakyTruncated)
    $alerts += @(Get-TunnelRows $rows $tunnel $alertNow)
    $alerts += @(Get-SeatBlockedRows $blockedTasks $blockedLogs $alertNow)
    $alerts += @(Get-MainPushRows $mainRuns $mainJobs)
}
# The owner is the PR's seat as the seat tables read it: the board Seat, or the Owner line (alone with -NoBoard).
$alertPrSeat = if ($signals -and $signals.PrSeat) { $signals.PrSeat } else {
    $ps = @{}
    foreach ($pr in @($data.data.repository.pullRequests.nodes)) { if ($pr) { $s = Get-PrSeat $pr @{} $fleetLogin; if ($s) { $ps[[int]$pr.number] = $s } } }
    $ps
}
# FINDINGS-STALE, and on the lead's live table sweep (or with -Notify) its nudge and lead alert, once per PR head (#2591).
$findingsNotify = Test-FindingsNotify -Notify:$Notify -NoNotify:$NoNotify -NoAlerts:$NoAlerts -Report:$Report -Json ([bool]$Json) `
    -NoBus:$NoBus -FakeGh ([bool]$env:PR_SWEEP_GH) -Out $Out -Ci ([bool]$env:GITHUB_ACTIONS) -Seat "$env:DEV_SYNC_SEAT"
$findingsLedger = if (-not $findingsNotify) { '' } elseif ($FindingsLedgerFile) { $FindingsLedgerFile } else {
    $sf = Get-SeatStateFile (Get-GitCommonDir)
    if ($sf) { Join-Path (Split-Path $sf -Parent) 'pr-sweep-findings.json' } else { '' }
}
$findingsStep = Invoke-FindingsStaleStep $data $alertNow $NotNow $alertPrSeat $findingsNotify $findingsLedger
$alerts += @($findingsStep.Rows)
$findingsLines = @($findingsStep.Lines)
# QUEUE BLOCKED (#2128) and STAGE-WAIT (#2129), from data already read: no further call per PR (rule 128).
$alerts += @(Get-QueueBlockedRows $data $rows $alertNow $alertPrSeat $fleetLogin $NotNow)
$alerts += @(Get-StageWaitRows $data $rows $alertNow $alertPrSeat $alerts $NotNow)

# FLAKY rows (#1951): a failed test that passed on a re-run of the same head. A fixture supplies flakyRuns,
# flakyJobs, flakyLogs and flakyIssues and makes no call; a table sweep on this machine reads
# them live (one listing, cached 10 minutes in .worktrees\pr-sweep-flaky.json). Skipped under 500 API calls left.
$flaky = @()
$flakyRepeat = @()
$flakyNotes = @()
$mergeGroupFail = @()
$mergeGroupWrites = @()
$flakyFixture = [bool]($Json -and $data.PSObject.Properties['flakyRuns'])
$flakyLive = (-not $NoAlerts -and -not $Report -and -not $Json -and -not $env:PR_SWEEP_GH -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS)
if ($flakyFixture -or $flakyLive) {
    try {
        $flakyIo = $null
        if ($flakyFixture) { $flakyIo = New-FlakyFixtureIo $data }
        else {
            $remaining = Invoke-Gh @('api', 'rate_limit', '--jq', '.resources.core.remaining')
            if ($remaining -and [int]$remaining -lt $FlakyMinRateRemaining) { $flakyNotes += "flaky: skipped, only $remaining GitHub API calls left." }
            else { $flakyIo = New-FlakyLiveIo { param($ghArgs) Invoke-Gh $ghArgs } $Repo $Now }
        }
        if ($flakyIo) {
            $flakyFile = if ($FlakyStateFile) { $FlakyStateFile } elseif ($flakyLive) {
                $sf = Get-SeatStateFile (Get-GitCommonDir)
                if ($sf) { Join-Path (Split-Path $sf -Parent) 'pr-sweep-flaky.json' } else { '' }
            } else { '' }
            $flakyState = Read-FlakyState $flakyFile
            $flakyNow = $Now.ToUniversalTime()
            $flakyRes = Get-FlakeTestRows $flakyIo $flakyState $flakyNow
            # MERGE-GROUP FAIL (#3191), before FLAKY REPEAT so its log reads note when more than 5 tests failed.
            # The issues are written only by the lead's live sweep (they are signed mailbot.lead); any other seat, and a dry
            # run (-NoIssueWrites), swaps the live writer for the fixture's recorder.
            try {
                $mgIo = $flakyIo
                $mgDry = $NoIssueWrites -or ("$env:DEV_SYNC_SEAT" -notmatch '^(mailbot\.)?lead$')
                if ($mgDry -and -not $flakyFixture) {
                    $rec = New-FlakyFixtureIo ([pscustomobject]@{})
                    $mgIo = @{}; foreach ($k in $flakyIo.Keys) { $mgIo[$k] = $flakyIo[$k] }
                    $mgIo.FileIssue = $rec.FileIssue; $mgIo.Writes = $rec.Writes
                }
                $mgRes = Get-MergeGroupFailRows $mgIo $flakyState $flakyNow $Repo -NoLedger:($flakyFixture -or $mgDry)
                $mergeGroupFail = @($mgRes.Rows); $flakyNotes += @($mgRes.Notes)
                if ($mgIo.ContainsKey('Writes')) { $mgW = & $mgIo.Writes; $mergeGroupWrites = @($mgW) }
            } catch { $flakyNotes += "merge-group fail: the check failed ($($_.Exception.Message))." }
            $flakyRepeatRes = $null
            try { $flakyRepeatRes = Get-FlakyRepeatRows $flakyIo $flakyState $flakyNow @($flakyRes.Rows) } catch { $flakyNotes += "flaky repeat: the check failed ($($_.Exception.Message))." }
            if ($flakyRepeatRes) { $flakyRepeat = @($flakyRepeatRes.Rows); $flakyNotes += @($flakyRepeatRes.Notes) }
            Optimize-FlakyState $flakyState $flakyNow
            Save-FlakyState $flakyFile $flakyState
            $flaky = @($flakyRes.Rows)
            $flakyNotes += @($flakyRes.Notes)
        }
    } catch { Write-Warning "pr-sweep: flaky check failed: $($_.Exception.Message)"; $flakyNotes += 'flaky: the check failed, see the warning.' }
}
$flakyFlagged = @($flaky | Where-Object { $_.flagged })
$flakyRepeatFlagged = @($flakyRepeat | Where-Object { $_.flagged })
$mergeGroupFlagged = @($mergeGroupFail | Where-Object { $_.flagged })

# The Synapse bus (#883) and the disk (#1067) are checked by the table sweep and by -Report (#1525), through these.
$busDown = $false
$diskLow = $false
# Up, restarted (post the alert line it prints), or down.
function Invoke-BusWatch([switch] $SayWhenSkipped) {
    if ($NoBus -or $Json -or $env:GITHUB_ACTIONS) {
        if ($SayWhenSkipped) { Write-Output ('bus watch skipped (' + $(if ($NoBus) { '-NoBus' } elseif ($env:GITHUB_ACTIONS) { 'CI' } else { '-Json' }) + ')') }
    } else {
        $busOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'bus-watchdog.ps1')
        $busCode = $LASTEXITCODE
        $busOut | ForEach-Object { Write-Output $_ }
        $script:busDown = $busCode -ne 0
        # Board tasks (#1205): done for a merged PR or closed issue, the owner told once. Lines show only what changed or
        # what it left (a PR closed unmerged, its issue open). Never with the bus down; a failure is one line.
        if (-not $script:busDown) {
            $btOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'board-tasks.ps1') -Apply
            $btOut | ForEach-Object { Write-Output $_ }
        }
    }
}
# DISK LOW under 50 GB, a sweep started by itself under 30 GB, DISK CRITICAL under 10 GB. With -SayWhenSkipped (-Report), a
# skipped check says so in one line instead of saying nothing.
function Invoke-DiskWatch([switch] $SayWhenSkipped) {
    # -DiskFreeGB (the tests) runs it anywhere, CI included; otherwise only a table sweep on this machine.
    $skip = $null
    if ($NoDisk) { $skip = '-NoDisk' }
    elseif ($DiskFreeGB -lt 0) {
        if ($env:GITHUB_ACTIONS) { $skip = 'CI' }
        elseif ($Json) { $skip = '-Json' }
        elseif ($Out -ne 'table') { $skip = "-Out $Out" }
    }
    if ($skip) {
        if ($SayWhenSkipped) { Write-Output "disk watch skipped ($skip)" }
        return
    }
    $diskArgs = @(if ($DiskFreeGB -ge 0) { '-FreeGB', "$DiskFreeGB" }; if ($DiskStateFile) { '-StateFile', $DiskStateFile })
    $diskOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'disk-watch.ps1') @diskArgs
    $diskCode = $LASTEXITCODE
    $diskOut | ForEach-Object { Write-Output $_ }
    # 10 is low; any other failure is the check itself breaking, shown as such rather than as a silent flag.
    if ($diskCode -eq 10) { $script:diskLow = $true }
    elseif ($diskCode -ne 0) { Write-Output "DISK CHECK ERROR: disk-watch.ps1 exited $diskCode; run it by hand to see why."; $script:diskLow = $true }
}
if ($Report) {
    # UTF-8 out: the arrows and marks would reach gh garbled in the console's code page.
    try { [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false } catch { }
    $at = $Now.ToUniversalTime()
    $sinceOverride = $null
    if (Test-OwnerDailyTooEarly $Edition $at -AllowEarly:$AllowEarly -HasSince ([bool]$Since)) {
        # Remove the last run's files, so nothing that reads the folder posts yesterday's report again (as the exit-3 path does).
        if ($ReportDir) {
            $earlyDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ReportDir)
            foreach ($f in 'owner-report-discord.txt', 'owner-report-data.txt', 'owner-report-merged.txt') { Remove-Item -LiteralPath (Join-Path $earlyDir $f) -Force -ErrorAction SilentlyContinue }
        }
        Write-Output "owner report: too early (it is $($at.ToString('HH:mm')) UTC; a daily run before 07:00 would report the previous day). Wait until 07:00 UTC and run again. -AllowEarly is only for re-sending an earlier report on purpose."
        exit 2
    }
    if ($Since) {
        $parsed = [datetime]::MinValue
        $styles = [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal
        if (-not [datetime]::TryParse($Since, [Globalization.CultureInfo]::InvariantCulture, $styles, [ref] $parsed)) {
            Write-Output "pr-sweep: -Since '$Since' isn't a date and time (for example 2026-11-29T00:00:00Z)."
            exit 2
        }
        $sinceOverride = $parsed
    }
    $diskGB = $null
    $pipelineNote = ''
    if ($Json) {
        $rep = $data.report
        $comments = @($rep.comments); $merged = @($rep.merged); $runs = @($rep.runs); $checklist = "$($rep.checklist)"
        $states = $rep.issueStates; $bugs = @($rep.bugs); $dataLoss = @($rep.dataLoss); $needsHuman = @($rep.needsHuman)
        if ($DiskFreeGB -ge 0) { $diskGB = $DiskFreeGB }
    } else {
        $owner, $name = $Repo.Split('/', 2)
        # The tracker's newest 50 comments (#1069), in the REST shape the report reads.
        $commentQuery = 'query($o: String!, $n: String!) { repository(owner: $o, name: $n) { issue(number: 1069) { comments(last: 50) { nodes { author { login } createdAt body } } } } }'
        $recentRaw = Invoke-Gh @('api', 'graphql', '-f', "query=$commentQuery", '-f', "o=$owner", '-f', "n=$name")
        $comments = if ($recentRaw) {
            @(($recentRaw | ConvertFrom-Json).data.repository.issue.comments.nodes | ForEach-Object {
                    [pscustomobject]@{ user = @{ login = "$($_.author.login)" }; created_at = $_.createdAt; body = $_.body } })
        } else { @() }
        $previous0 = Get-PreviousReportData $comments $fleetLogin $at
        $start0 = if ($sinceOverride) { $sinceOverride } else { Get-OwnerWindow $Edition $at $previous0 }
        $sinceIso = Format-OwnerTime $start0 "yyyy-MM-dd'T'HH:mm:ss'Z'"
        $mergedRaw = Invoke-Gh @('pr', 'list', '--repo', $Repo, '--state', 'merged', '--search', "merged:>=$sinceIso", '--limit', '300', '--json', 'number,title,mergedAt,createdAt,labels')
        $merged = ConvertFrom-JsonList $mergedRaw
        $runsRaw = Invoke-Gh @('run', 'list', '--repo', $Repo, '--workflow', 'ci.yml', '--created', ">=$((Format-OwnerTime $start0.AddHours(-6) "yyyy-MM-dd'T'HH:mm:ss'Z'"))", '--limit', '1000', '--json', 'databaseId,status,conclusion,createdAt,updatedAt')
        $runs = ConvertFrom-JsonList $runsRaw
        # #1119: the jobs of each run that didn't succeed, to tell a fast-fail cancel (a failed job) from waste.
        # One read each, at most 100 a report; runs past that keep their own conclusion, and the report says so.
        # Only runs the report counts (finished inside its window), so the 100 reads go where they matter.
        $end0 = if ($sinceOverride) { $at } else { Get-OwnerWindowEnd $Edition $at }
        $needJobs = @($runs | Where-Object {
                $t = ConvertTo-OwnerUtc $(if ($_.updatedAt) { $_.updatedAt } else { $_.createdAt })
                "$($_.status)" -eq 'completed' -and "$($_.conclusion)" -in 'failure', 'timed_out', 'cancelled' -and $null -ne $t -and $t -ge $start0 -and $t -le $end0
            })
        foreach ($r in @($needJobs | Select-Object -First 100)) {
            $jobsRaw = Invoke-Gh @('api', "repos/$Repo/actions/runs/$($r.databaseId)/jobs?filter=latest&per_page=100")
            if ($jobsRaw) { $r | Add-Member -NotePropertyName jobs -NotePropertyValue @(($jobsRaw | ConvertFrom-Json).jobs) -Force }
        }
        if ($needJobs.Count -gt 100) {
            $pipelineNote = "jobs read for 100 of $($needJobs.Count) unsuccessful runs; the rest count by their own conclusion"
            Write-Warning "pr-sweep: $pipelineNote."
        }
        $bugFields = 'number,title,state,stateReason,createdAt,closedAt,labels'
        $openBugsRaw = Invoke-Gh @('issue', 'list', '--repo', $Repo, '--label', 'bug', '--state', 'open', '--limit', '500', '--json', $bugFields)
        $closedBugsRaw = Invoke-Gh @('issue', 'list', '--repo', $Repo, '--label', 'bug', '--state', 'closed', '--search', "closed:>=$sinceIso", '--limit', '500', '--json', $bugFields)
        # Assigned first: ConvertFrom-JsonList returns its list as one object, and @() around the call would nest it.
        $openBugs = ConvertFrom-JsonList $openBugsRaw
        $closedBugs = ConvertFrom-JsonList $closedBugsRaw
        $bugs = @($openBugs) + @($closedBugs)
        $dataLossRaw = Invoke-Gh @('issue', 'list', '--repo', $Repo, '--label', 'data-loss', '--state', 'open', '--limit', '100', '--json', $bugFields)
        $dataLoss = ConvertFrom-JsonList $dataLossRaw
        $needsHumanRaw = Invoke-Gh @('issue', 'list', '--repo', $Repo, '--label', 'needs-human', '--state', 'open', '--limit', '100', '--json', 'number,title,createdAt')
        $needsHuman = ConvertFrom-JsonList $needsHumanRaw
        $issueRaw = Invoke-Gh @('api', "repos/$Repo/issues/917")
        $checklist = if ($issueRaw) { "$(($issueRaw | ConvertFrom-Json).body)" } else { '' }
        # The state and age of every issue or PR #917 names, in one query.
        # The first number of each checkbox line, as Get-AlphaTally reads it; numbers in prose are left out.
        $refs = @($checklist -split "`r?`n" | Where-Object { $_ -match '^\s*[-*]\s+\[[ xX]\]\s+.*?#(\d+)' } |
            ForEach-Object { if ($_ -match '#(\d+)') { $Matches[1] } } | Sort-Object -Unique | Select-Object -First 100)
        $states = [pscustomobject]@{}
        $stateRaw = 'none needed'
        if ($refs.Count -gt 0) {
            $fields = ($refs | ForEach-Object { "i${_}: issueOrPullRequest(number: $_) { ... on Issue { state createdAt } ... on PullRequest { state createdAt } }" }) -join ' '
            # Read directly, not through Invoke-Gh: one number that resolves to nothing (a deleted or moved issue)
            # makes GraphQL answer with errors and a non-zero exit, yet the other numbers' data is still there.
            $ErrorActionPreference = 'Continue'
            $savedEnc = Enter-GhUtf8
            try { $stateRaw = (& $gh api graphql -f "query=query(`$o: String!, `$n: String!) { repository(owner: `$o, name: `$n) { $fields } }" -f "o=$owner" -f "n=$name" 2>$null) -join "`n" } finally { Exit-GhUtf8 $savedEnc }
            $ErrorActionPreference = 'Stop'
            $repoNode = $null
            if ($stateRaw) { try { $repoNode = ($stateRaw | ConvertFrom-Json).data.repository } catch { $repoNode = $null } }
            if (-not $repoNode) { $stateRaw = $null }
            if ($repoNode) {
                # Built as a hashtable: Add-Member refuses a number such as '70' as a property name.
                $found = [ordered]@{}
                foreach ($r in $refs) { $v = $repoNode."i$r"; if ($v) { $found[$r] = $v } }
                $states = [pscustomobject]$found
            }
        }
        if ($env:GITHUB_ACTIONS -or $NoDisk) { } elseif ($DiskFreeGB -ge 0) { $diskGB = $DiskFreeGB } else {
            $drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($PSScriptRoot).Substring(0, 1)) -ErrorAction SilentlyContinue
            if ($drive) { $diskGB = $drive.Free / 1GB }
        }
        # Every read: a failed one would otherwise show as an empty list, such as 'serious open: 0'.
        if (-not $recentRaw -or $null -eq $mergedRaw -or $null -eq $runsRaw -or $null -eq $openBugsRaw -or $null -eq $closedBugsRaw -or
            $null -eq $dataLossRaw -or $null -eq $needsHumanRaw -or -not $issueRaw -or -not $stateRaw) {
            # Not on stdout: the report is pasted as printed.
            Write-Warning "pr-sweep: can't read part of the report's data from GitHub; check the report before posting it."
        }
    }
    # The window starts where the last report of either edition ended; trends compare like with like (an
    # hourly with the last hourly, a daily with the last daily), so an hour isn't set against a whole day.
    $previousAny = Get-PreviousReportData $comments $fleetLogin $at
    $previous = Get-PreviousReportData $comments $fleetLogin $at $Edition
    # Not a variable named since: PowerShell names ignore case, and it would write into the [string] -Since parameter.
    $windowStart = if ($sinceOverride) { $sinceOverride } else { Get-OwnerWindow $Edition $at $previousAny }
    # A daily ends at the latest 07:00 (a dry run with -Since ends now).
    $windowEnd = if ($sinceOverride) { $at } else { Get-OwnerWindowEnd $Edition $at }
    $inWindow = { param($v) $t = ConvertTo-OwnerUtc $v; $null -ne $t -and $t -ge $windowStart -and $t -le $windowEnd }
    $mergedIn = @($merged | Where-Object { $_ -and (& $inWindow $_.mergedAt) } | Sort-Object { ConvertTo-OwnerUtc $_.mergedAt })
    $alpha = Get-AlphaTally $checklist $states
    # G7: helpers are the seats Get-SeatRows judges ($Seats: dev1, lead and qa, plus a running dev2, dev3 or
    # docs); busy = not idle and not offline (needs the board). review, spec and coach have no idle signal,
    # so they aren't counted.
    $helpers = @(@($Seats) + @($extraSeats))
    $busy = if ($NoBoard) { $null } else {
        $idle = @($seatRows | ForEach-Object { "$($_.Seat)" }) + @($offline | ForEach-Object { "$($_.Seat)" })
        @($helpers | Where-Object { $_ -notin $idle }).Count
    }
    # #2291: today's escape-hatch uses (UTC day of this report). The qa-pass verdicts come from the fleet PRs'
    # newest comments (the fixture's report.escapeComments with -Json); a read that fails counts 0.
    $todayUtc = $at.Date
    $escapeComments = if ($Json) { @($data.report.escapeComments) } else {
        try {
            $escQuery = 'query($q: String!) { search(query: $q, type: ISSUE, first: 50) { nodes { ... on PullRequest { comments(last: 30) { nodes { createdAt body author { login } } } } } } }'
            $escRaw = Invoke-Gh @('api', 'graphql', '-f', "query=$escQuery", '-f', "q=repo:$Repo is:pr label:fleet updated:>=$($todayUtc.ToString('yyyy-MM-dd'))")
            if ($escRaw) { @(($escRaw | ConvertFrom-Json).data.search.nodes | Where-Object { $_.comments } | ForEach-Object { $_.comments.nodes }) } else { @() }
        } catch { @() }
    }
    $escapeQa = Measure-Days (Get-ForcedQaDays $escapeComments $fleetLogin $todayUtc $at)
    $escapePush = Measure-Days (Get-PrepushForceDays (Get-PrepushForceLogPath) $todayUtc $at)
    # #2300: -AllowWorkflow's comments are on PRs into website, which carry the fleet label too (merge.ps1 needs it),
    # so the label:fleet search above sees them; no second query.
    $escapeWorkflow = Measure-Days (Get-ForcedWorkflowDays $escapeComments $fleetLogin $todayUtc $at)
    $escapeStart = Measure-Days (Get-StartForceDays (Get-StartForceLogPath) $todayUtc $at)
    $figures = [pscustomobject]@{
        Merged = $mergedIn.Count; MergedList = $mergedIn; Alpha = $alpha
        Bugs = (Get-BugFigures $bugs $dataLoss $windowStart $windowEnd); Times = (Get-MergeTimes $mergedIn)
        Pipeline = (Get-PipelineFigures @($runs | Where-Object { $_ -and (& $inWindow $(if ($_.updatedAt) { $_.updatedAt } else { $_.createdAt })) }))
        Busy = $busy; Helpers = $helpers.Count; DiskGB = $diskGB; PipelineNote = $pipelineNote
        EscapeQa = $escapeQa; EscapePrepush = $escapePush; EscapeWorkflow = $escapeWorkflow; EscapeStart = $escapeStart
        NeedsYou = (Get-NeedsYou $alpha.MaintainerOpen $needsHuman)
    }
    # A relative -ReportDir is resolved against PowerShell's location, not .NET's current directory (they differ after cd).
    if ($ReportDir) { $ReportDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ReportDir) }
    # The bus and the disk (#1525): checked on every report run too, so hours of report-only sweeps can't let the disk fill up. Their lines
    # come after the report, so the report's own format (#1069) is unchanged at the top; a check that throws becomes one ERROR line, and the exit code stays the report's (0, or 3 for nothing new): the lines are the signal.
    $hostLines = @(try { Invoke-BusWatch -SayWhenSkipped } catch { "BUS CHECK ERROR: $($_.Exception.Message)" }; try { Invoke-DiskWatch -SayWhenSkipped } catch { "DISK CHECK ERROR: $($_.Exception.Message)" })
    # News is anything since the last report of either edition, so an hourly doesn't repeat the daily's.
    if ($Edition -eq 'hourly' -and -not (Test-OwnerNews $figures $previousAny)) {
        # Remove the last run's files, so nothing that reads the folder posts them again.
        if ($ReportDir) { foreach ($f in 'owner-report-discord.txt', 'owner-report-data.txt', 'owner-report-merged.txt') { Remove-Item -LiteralPath (Join-Path $ReportDir $f) -Force -ErrorAction SilentlyContinue } }
        Write-Output "pr-sweep: nothing new since $(Format-OwnerTime $windowStart 'HH:mm') UTC: no report to post."
        $hostLines | Write-Output
        exit 3
    }
    $reportLines = Format-OwnerReport $Edition $windowStart $windowEnd $figures $previous
    if ($ReportDir) {
        $split = Split-OwnerReport $reportLines 2000
        $null = New-Item -ItemType Directory -Force -Path $ReportDir
        $utf8 = New-Object Text.UTF8Encoding $false
        $discordFile = Join-Path $ReportDir 'owner-report-discord.txt'
        $dataFile = Join-Path $ReportDir 'owner-report-data.txt'
        [IO.File]::WriteAllText($discordFile, ($split.Parts -join "`n<!-- next message -->`n"), $utf8)
        [IO.File]::WriteAllText($dataFile, $split.Data, $utf8)
        $mergedFile = Join-Path $ReportDir 'owner-report-merged.txt'
        [IO.File]::WriteAllText($mergedFile, $split.Merged, $utf8)
        Write-Output "pr-sweep: owner report written: $discordFile ($($split.Parts.Count) message(s), $(@($split.Parts | ForEach-Object { $_.Length }) -join ' + ') characters); $dataFile ($($split.Data.Length) characters); $mergedFile (for the lead, not posted)."
        $hostLines | Write-Output
        exit 0
    }
    $reportLines | Write-Output
    $hostLines | Write-Output
    exit 0
}

if ($Out -eq 'json') {
    [ordered]@{
        generatedAt = $Now.ToUniversalTime().ToString('o')
        repo        = $Repo
        prs         = @($rows)
        issues      = @($issues)
        decisions   = @($decisions)
        seats       = @($seatRows)
        boardGaps   = @($gaps)
        seatsOffline = @($offline)
        staleSeatTasks = @($staleTasks)
        migrationClashes = @($clashes)
        overlaps = @($overlaps)
        alerts = @($alerts)
        flaky = @($flaky | ForEach-Object { $_ | Select-Object test, job, step, pr, runId, attempt, event, headSha, issue, issueState })
        flakyRepeat = @($flakyRepeat | ForEach-Object { $_ | Select-Object test, hits, detail, issue, issueState, flagged })
        flakyNotes = @($flakyNotes)
        mergeGroupFail = @($mergeGroupFail | ForEach-Object { $_ | Select-Object test, job, pr, runId, attempt, link, issue, flagged, text })
        mergeGroupWrites = @($mergeGroupWrites | ForEach-Object { $_ | Select-Object Kind, Number, Title, Body, Labels })
    } | ConvertTo-Json -Depth 8 | Write-Output
    exit 0
}

$rows | Format-Table -AutoSize -Wrap PR, Title, Merge, CI, Notes, Waiting, Idle, Flags | Out-String -Width 220 | Write-Output
if ($issues.Count -gt 0) {
    $issues | Format-Table -AutoSize Issue, Flag, Detail | Out-String -Width 220 | Write-Output
}
if ($flaky.Count -gt 0) {
    Write-Output 'FLAKY (#1951; a test failed and passed on a re-run of the same code; file a Flaky: issue for UNFILED):'
    $flaky | ForEach-Object { Write-Output $_.text }
}
if ($flakyRepeat.Count -gt 0) {
    Write-Output 'FLAKY REPEAT (#2553; a test that failed in 2 or more PRs, or main, in 7 days; file a Flaky: issue for UNFILED):'
    $flakyRepeat | ForEach-Object { Write-Output $_.text }
}
if ($mergeGroupFail.Count -gt 0) {
    Write-Output 'MERGE-GROUP FAIL (#3191; a test failed in the merge queue; re-queue the PR by hand once the failure is not its diff):'
    $mergeGroupFail | ForEach-Object { Write-Output $_.text }
}
foreach ($w in $mergeGroupWrites) {
    $what = if ($w.Kind -eq 'open') { "open issue '$($w.Title)'" } else { "comment on #$($w.Number)" }
    Write-Output "pr-sweep: merge-group fail: recorded, not sent: $what"
}
foreach ($n in $flakyNotes) { Write-Output "pr-sweep: $n" }
foreach ($n in $findingsLines) { Write-Output "pr-sweep: $n" }
if ($alerts.Count -gt 0) {
    Write-Output 'ALERTS (#2012; each row says what to do):'
    $alerts | Format-Table -AutoSize -Wrap Flag, Ref, Detail | Out-String -Width 240 | Write-Output
}
$cutPrs = @(@($data.data.repository.pullRequests.nodes) | Where-Object { $_.filesCut } | ForEach-Object { "#$($_.number)" })
if ($cutPrs.Count -gt 0) {
    Write-Output "FILES CUT SHORT (#2436): clash check incomplete for $($cutPrs -join ', '): their full file lists couldn't be read, so only the first 100 files were checked, and each is shown as touching android/."
}
if ($clashes.Count -gt 0) {
    Write-Output 'MIGRATION CLASH (store migrations apply in order; rule 126):'
    $clashes | Format-Table -AutoSize -Wrap Number, PRs, Detail | Out-String -Width 220 | Write-Output
}
if ($overlaps.Count -gt 0) {
    Write-Output 'OVERLAP (two cleared PRs change the same source file; the newer waits, #2686):'
    $overlaps | Format-Table -AutoSize -Wrap Number, PRs, Detail | Out-String -Width 220 | Write-Output
}
if ($offline.Count -gt 0) {
    # Before idle seats: a seat that isn't running can't take anything (rule 119).
    Write-Output "SEATS OFFLINE (no running process; rule 119): $(@($offline | ForEach-Object { "$($_.Seat) ($($_.LastSeen))" }) -join '; '). The lead restarts a seat listed on 2 sweeps in a row with start-fleet.ps1 -Restart <seat> -Unattended, at most once an hour (docs/fleet.md, a seat that crashed or vanished)."
}
if ($bigContext.Count -gt 0) {
    Write-Output "CONTEXT (last turn over $([math]::Round($ContextTokens / 1000, 0))k tokens: every turn rereads it; #1090): $(@($bigContext | ForEach-Object { '{0} ({1:n0}k)' -f $_.Seat, [math]::Round($_.Tokens / 1000, 0) }) -join '; '). The lead restarts it at its next merge boundary (docs/fleet.md, Restarting a seat)."
}
if ($usageRow) { Write-Output $usageRow }
if ($staleTasks.Count -gt 0) {
    # Not expected and not running, with work still on the board (#1234): fix the item, or start the seat
    # (start-fleet.ps1 -Seats <seat>), rather than treat the seat as missing.
    Write-Output "STALE SEAT TASKS (not an expected seat, not running): $(@($staleTasks | ForEach-Object { "$($_.Seat) $($_.Item) $($_.Status)" }) -join '; '). Fix the item's Seat field or move it to a running seat; don't restart the seat for it."
}
if ($seatRows.Count -gt 0) {
    Write-Output 'IDLE SEATS (suggestions only; the lead dispatches):'
    $seatRows | Format-Table -AutoSize -Wrap Seat, Evidence, Next, Why | Out-String -Width 220 | Write-Output
}
if ($atWork.Count -gt 0 -or @($signals.Unattributed).Count -gt 0) {
    # Each busy seat's newest evidence (rule 114), so a wrong idle call can be checked at a glance.
    # Every busy seat, a non-default one with a board item or a push included (#1234).
    $busySeats = @(@($Seats) + @($atWork.Keys | Where-Object { $_ -notin $Seats } | Sort-Object))
    $line = @($busySeats | Where-Object { $atWork.ContainsKey($_) } | ForEach-Object { "${_}: $(@($atWork[$_]) -join ', ')" }) -join '; '
    if (@($signals.Unattributed).Count -gt 0) { $line += "; unattributed (no board Seat or Owner line): #$(@($signals.Unattributed) -join ', #')" }
    Write-Output "SEATS AT WORK: $line"
}
if ($gaps.Count -gt 0) {
    Write-Output 'BOARD-GAP (fill these so IDLE SEATS is right):'
    $gaps | Format-Table -AutoSize Issue, PR, Missing, Fix | Out-String -Width 220 | Write-Output
}
if ($decisions.Count -gt 0) {
    Write-Output 'DECISIONS (needs-lead):'
    $decisions | Format-Table -AutoSize -Wrap Item, Age, Seat, Title, Flag | Out-String -Width 220 | Write-Output
    $decisions | Where-Object { $_.Alert } | ForEach-Object { Write-Output $_.Alert }
}
Invoke-BusWatch
Invoke-DiskWatch
# Memory (#1971, #2066): MEMORY LOW under 2.5 GB available, with what uses the most. -MemoryFreeMB (the tests) runs it
# anywhere; otherwise only a table sweep on this machine. No reading, no row.
$memoryLow = $false
if (-not $NoMemory -and ($MemoryFreeMB -ge 0 -or (-not $Json -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS))) {
    $availMB = $null
    if ($MemoryFreeMB -ge 0) { $availMB = [int]$MemoryFreeMB } else {
        try {
            $perf = Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory -ErrorAction Stop
            if ([int]$perf.AvailableMBytes -gt 0) { $availMB = [int]$perf.AvailableMBytes }
        } catch {}
    }
    # The hold-heavy-jobs floor is heavy.ps1's, which MAILCRANE_HEAVY_MIN_FREE_MB_OTHER changes there too (#1977 review).
    $lowUnder = 2048
    if ($env:MAILCRANE_HEAVY_MIN_FREE_MB_OTHER) { $lowUnder = [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB_OTHER }
    # Below 2.5 GB the row also suggests `gradlew --stop` (#2066).
    $stopUnder = 2560
    if ($null -ne $availMB -and $availMB -lt [Math]::Max($lowUnder, $stopUnder)) {
        $memoryLow = $true
        $top = @(Get-Process -ErrorAction SilentlyContinue | Sort-Object WorkingSet64 -Descending | Select-Object -First 5 |
            ForEach-Object { '{0} {1} {2} MB' -f $_.ProcessName, $_.Id, [int]($_.WorkingSet64 / 1MB) })
        $daemons = $null
        try {
            $procs = if ($ProcessFile) { Get-Content -Raw -LiteralPath $ProcessFile | ConvertFrom-Json } else { Get-CimInstance Win32_Process -Filter "Name = 'java.exe'" -ErrorAction Stop }
            $daemons = Get-GradleDaemons @($procs)
        } catch {}
        Write-Output (Get-MemoryRow $availMB $lowUnder $stopUnder $top $daemons)
    }
}
# The heavy slot (#1210): its holder and age; HEAVY-STUCK, with the pid and seat, over 15 minutes.
$heavyStuck = $false
$heavyError = $false
# -HeavyLockFile (the tests) runs it anywhere; otherwise only a table sweep on this machine.
if (-not $NoHeavy -and ($HeavyLockFile -or (-not $Json -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS))) {
    $savedLock = $env:MAILCRANE_HEAVY_LOCK_FILE
    if ($HeavyLockFile) { $env:MAILCRANE_HEAVY_LOCK_FILE = $HeavyLockFile }
    try {
        $heavyOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'heavy.ps1') -Status
        $heavyCode = $LASTEXITCODE
    } finally {
        if ($savedLock) { $env:MAILCRANE_HEAVY_LOCK_FILE = $savedLock } else { Remove-Item Env:\MAILCRANE_HEAVY_LOCK_FILE -ErrorAction SilentlyContinue }
    }
    $heavyOut | ForEach-Object { Write-Output $_ }
    if ($heavyCode -eq 10) { $heavyStuck = $true }
    elseif ($heavyCode -ne 0) { Write-Output "HEAVY CHECK ERROR: heavy.ps1 -Status exited $heavyCode; run it by hand to see why."; $heavyError = $true }
}
# STALLED WAIT (#1673): a seat waiting on a heavy job whose process is gone. -HeavyLockFile or
# -SeatStatusFile (the tests, or the lead with the bus statuses) runs it anywhere; otherwise only a table
# sweep on this machine.
$stalled = @()
$stalledError = $false
if (-not $NoHeavy -and ($HeavyLockFile -or $SeatStatusFile -or (-not $Json -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS))) {
    . (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
    $jobLock = if ($HeavyLockFile) { $HeavyLockFile } elseif ($env:MAILCRANE_HEAVY_LOCK_FILE) { $env:MAILCRANE_HEAVY_LOCK_FILE } else { Join-Path $env:LOCALAPPDATA 'mailcrane\heavy.lock' }
    try {
        $stalled = Get-StalledWaits @(Get-HeavyJobRecords $jobLock) (Read-SeatStatuses $SeatStatusFile) $Now.ToUniversalTime() {
            param($r) Test-HeavyJobAlive ([int]$r.pid) ([long]$r.pidStart) $r.endedTicks
        }
    } catch {
        $stalledError = $true
        Write-Output "STALLED WAIT CHECK ERROR: $($_.Exception.Message)"
    }
    foreach ($w in $stalled) {
        $what = if ($w.Status) { "its status still says '$($w.Status)'" } else { 'no status given' }
        Write-Output "STALLED WAIT: $($w.Seat) in $($w.Dir): its heavy job (pid $($w.Pid), $($w.Command)) started $($w.Minutes) min ago and $($w.How), and $what. dev_wake the seat: the result it waits for has come and was missed, or never will."
    }
}
# Dropped schedules (#1166): board-sync, advisories or the nightly dispatched when GitHub skipped their cron.
# Only a table sweep on this machine; a warning row doesn't fail the sweep, a FAILING, STUCK or MISSED row does.
$kickFlag = $false
if (-not $NoBoardSync -and -not $Json -and -not $Report -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS) {
    $kickOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'schedule-kick.ps1') -Repo $Repo
    $kickCode = $LASTEXITCODE
    $kickOut | ForEach-Object { Write-Output $_ }
    # 1 = it printed a FAILING, STUCK or MISSED row; 3 = GitHub's rate limit (rule 128): stop the sweep too.
    if ($kickCode -eq 3) { Write-Output 'SCHEDULE-KICK: rate-limited by GitHub; stopping.'; exit 3 }
    if ($kickCode -eq 1) { $kickFlag = $true }
    elseif ($kickCode -ne 0) { Write-Output "SCHEDULE-KICK WARNING: schedule-kick.ps1 exited $kickCode; nothing more dispatched this sweep; run schedule-kick.ps1 by hand to see why."; $kickFlag = $true }
}
Write-Output "pr-sweep: $($rows.Count) open, $($flagged.Count) flagged; $($issues.Count) issue(s) flagged; $($offline.Count) seat(s) offline; $($staleTasks.Count) stale seat task(s); $($seatRows.Count) idle seat(s); $($decisions.Count) decision(s), $($stale.Count) stale; $($gaps.Count) board gap(s); $($clashes.Count) migration clash(es); $($alerts.Count) alert(s); $($flakyFlagged.Count) flaky test(s) to file; $($flakyRepeatFlagged.Count) repeat flake(s) to file$(if ($mergeGroupFlagged.Count -gt 0) { "; $($mergeGroupFlagged.Count) merge-group failure(s) to file" })$(if ($kickFlag) { '; a schedule needs a look' })$(if ($memoryLow) { '; memory is low' })$(if ($heavyStuck) { '; the heavy slot is stuck' })$(if ($heavyError) { '; the heavy check failed' })$(if ($stalled.Count -gt 0) { "; $($stalled.Count) stalled wait(s)" })$(if ($stalledError) { '; the stalled-wait check failed' })."
if ($flagged.Count -gt 0 -or @($issues | Where-Object { $_.Flag -ne 'READY-HELD-SEV' }).Count -gt 0 -or $stale.Count -gt 0 -or $busDown -or $diskLow -or $heavyStuck -or $heavyError -or $stalled.Count -gt 0 -or $stalledError -or $offline.Count -gt 0 -or $clashes.Count -gt 0 -or $alerts.Count -gt 0 -or $flakyFlagged.Count -gt 0 -or $flakyRepeatFlagged.Count -gt 0 -or $mergeGroupFlagged.Count -gt 0 -or $kickFlag) { exit 1 }
exit 0
