<#
.SYNOPSIS
One table of every open PR's real state, so nothing sits conflicting, red or cleared unnoticed (#687).

.DESCRIPTION
Read-only. One GraphQL call for every open PR, plus one jobs call per red run to name its failed step.
Each row has:
- the merge state (mergeable, mergeStateStatus);
- ci-ok on the head, by the first failed step (rule 82), not by the run's conclusion, which the fast
  fail turns into "cancelled";
- whether the head has any CI at all (rule 76);
- review: cleared at the head, by review's `mailbot-review/cleared` commit status on it (#700's
  Get-ReviewClearance; only a writer can set one, rule 96);
- QA, for a PR that touches android/: QA's `mailbot-qa/passed` status on the head (#762), not a label; wip and hold labels;
- who it's waiting on, and how many minutes since anything happened;
- the merge queue: in it, or removed from it (with GitHub's reason) since the last push.

Flags: CONFLICT, CI-FAIL (with the step), NO-CI (the head has had no CI for over 5 minutes),
QUEUE-EJECTED, QA-STALL (a cleared, green android/ PR with no QA pass on its head for over 20 minutes,
from the later of the clearance and the green ci-ok; rule 118, #946), IDLE (over 60 minutes with no
activity, while waiting on someone), READY-TO-QUEUE, and UNQUEUED (ready to queue for over 10 minutes but
not in the merge queue: a stuck auto-queue or a lapsed app token; #951, rule 120)
(cleared at the head, green, QA done or not needed, not queued).

Two more tables (#738): IDLE SEATS, the seats with nothing on GitHub showing them at work (rule 114,
#929): no board item In progress or In review (QA: in QA), no push to one of their PRs in the last 20
minutes, and no open PR waiting on them. A PR's seat is its board item's Seat field. Each idle row says
why (the last push, if any), and SEATS AT WORK prints each busy seat's evidence. Each idle seat comes
with the oldest agent-ready issue in its lane (the $Lanes table) that's free, unblocked and
touches no open fleet PR's files; and DECISIONS, every item labelled needs-lead with its age and the
seat that asked, flagged DECISION-STALE over 15 minutes with the alert line to post (rule 98).

A further table flags issues whose state disagrees with merged work (#716), reporting only:
ISSUE-OPEN-AFTER-MERGE (a merged PR into website or a stacked parent closes it, but it's open) and
ISSUE-CLOSED-WITHOUT-FIX (closed as completed in the last 7 days while the PRs linked to close it are
all unmerged).

Three more issue flags (#1076), from the lifecycle audit: SPECCED-UNLABELLED (an open issue with a spec
comment over 2 hours old, by the `<!-- mailcrane:spec -->` marker or a comment opening with
`**mailbot.spec: spec`, but no agent-ready label; the row names `label-ready.ps1`), READY-UNDISPATCHED
(agent-ready over 6 hours, by the label's event, with no open PR naming it and no board item In progress or
In review; bugs first, pipeline items marked) and STALE-TASK (a board item not Done whose issue is closed
or whose PR merged).

MIGRATION CLASH (#992, rule 126): the store applies its migrations in order under PRAGMA user_version,
so two open PRs that add the same leading number (#950 and #978 both added 0033), a number already on
main, or a number past the next free one with nothing open in between, means a rename, a conflict and a
re-review. Each row names the PRs and the order they should take.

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
Print the hourly report's data block for #561 instead of the tables (#974), ready to paste: the window
since the last report (the newest comment on #561 by the fleet's account that starts with
`**mailbot.lead: report`, or the last hour), the PRs merged in it, Actions runs and their failures and
cancels, open PRs by stage with their owner, #917's alpha checklist tally, the oldest review and QA waits,
and seats offline. The headline, decisions and problems are left for the lead. Read-only; exit 0
whenever GitHub could be read. With -Json, the fixture's `report` object holds `comments`, `merged`,
`runs` and `checklist`.

.PARAMETER ExpectedSeats
The seats that should be running (#951, rule 119): any without a running process (seat-memory.ps1's
`-n mailbot.<seat>` match) is printed in SEATS OFFLINE, with when seat-memory last saw it. Not -Seats:
that name is the idle table's list, and PowerShell names ignore case (#835). The check runs only for a
table sweep on this machine (never with -NoBoard or in GitHub Actions), or with -ProcessFile.

.PARAMETER ProcessFile
For the tests: a Win32_Process-shaped JSON list, as seat-memory.ps1 takes (and -SeatStateFile its state).

.PARAMETER NoBus
Don't run bus-watchdog.ps1 (#883). Without it, a table sweep on this machine checks the Synapse bus, restarts
it once when it's down, and prints a BUS row; it's never run with -Json, -Out json or in GitHub Actions.

.PARAMETER NoDisk
Don't run disk-watch.ps1 (#1067). Without it, a table sweep on this machine checks the free space on the
.worktrees drive: under 50 GB a DISK LOW row (a flag), under 30 GB it also starts disk-sweep -Apply through
heavy.ps1 by itself, and under 10 GB a DISK CRITICAL line for the lead to pass to the maintainer.

.PARAMETER DiskFreeGB
For the tests: the free space disk-watch.ps1 assumes, in GB. Giving it runs the disk check with -Json too.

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
    [switch] $NoBoard,
    # Skip the Synapse bus check (bus-watchdog.ps1, #883). It's skipped anyway with -Json, -Out json and in CI.
    [switch] $NoBus,
    # Skip the disk check (disk-watch.ps1, #1067). It's skipped anyway with -Json, -Out json and in CI.
    [switch] $NoDisk,
    [double] $DiskFreeGB = -1,
    [string[]] $ExpectedSeats = @('lead', 'dev1', 'dev2', 'dev3', 'review', 'qa', 'spec', 'docs', 'coach'),
    [string] $ProcessFile,
    [string] $SeatStateFile
)
$ErrorActionPreference = 'Stop'
$gh = if ($env:PR_SWEEP_GH) { $env:PR_SWEEP_GH } else { 'gh' }

function Invoke-Gh([string[]] $Arguments) {
    # Windows PowerShell turns a native program's stderr into errors; read only stdout and the exit code.
    $ErrorActionPreference = 'Continue'
    $out = & $gh @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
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
    pullRequests(states: OPEN, first: 100, orderBy: {field: CREATED_AT, direction: ASC}) {
      nodes {
        number title body isDraft headRefOid baseRefName mergeable mergeStateStatus updatedAt
        author { login } editor { login }
        labels(first: 30) { nodes { name } }
        files(first: 100) { nodes { path changeType } }
        mergeQueueEntry { state position }
        timelineItems(last: 20, itemTypes: [REMOVED_FROM_MERGE_QUEUE_EVENT, ADDED_TO_MERGE_QUEUE_EVENT, HEAD_REF_FORCE_PUSHED_EVENT, PULL_REQUEST_COMMIT]) {
          nodes {
            __typename
            ... on RemovedFromMergeQueueEvent { createdAt reason }
            ... on AddedToMergeQueueEvent { createdAt }
            ... on HeadRefForcePushedEvent { createdAt }
            ... on PullRequestCommit { commit { committedDate pushedDate } }
          }
        }
        commits(last: 1) {
          nodes {
            commit {
              committedDate
              statusCheckRollup {
                contexts(first: 100) {
                  nodes { ... on CheckRun { name status conclusion detailsUrl startedAt completedAt } }
                }
              }
            }
          }
        }
      }
    }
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
      nodes {
        number title body createdAt assignees(first: 5) { nodes { login } } labels(first: 30) { nodes { name } }
        timelineItems(last: 20, itemTypes: [LABELED_EVENT]) { nodes { ... on LabeledEvent { createdAt label { name } } } }
      }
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

# The board's items, a page at a time: it holds more than 100 (181 on 29 Nov), and items past the first
# page were reported as "not on the board" and their Seat and Status were missed. Merge-BoardPages
# follows endCursor.
$boardItems = @'
items(first: 100__AFTER__) {
        pageInfo { hasNextPage endCursor }
        nodes {
          content { __typename ... on Issue { number state } ... on PullRequest { number state } }
          fieldValues(first: 20) {
            nodes { ... on ProjectV2ItemFieldSingleSelectValue { name field { ... on ProjectV2SingleSelectField { name } } } }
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
        if (-not $page) { break }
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
        if (-not $next) { break }
        $all += @($next.nodes)
        $page = $next.pageInfo
    }
    $items.nodes = $all
}

# The first failed step of the run behind a check, as "job > step", or $null (#681).
function Get-FirstFailedStep([string] $DetailsUrl) {
    if ($Json) { return $null }
    if ($DetailsUrl -notmatch '/actions/runs/(\d+)') { return $null }
    # Filtered here, not with --jq: Windows PowerShell mangles the quotes in a jq argument.
    $raw = Invoke-Gh @('api', "repos/$Repo/actions/runs/$($Matches[1])/jobs?filter=latest")
    if (-not $raw) { return $null }
    foreach ($job in ($raw | ConvertFrom-Json).jobs) {
        foreach ($step in $job.steps) {
            if ($step.conclusion -eq 'failure') { return "$($job.name) > $($step.name)" }
        }
    }
    return $null
}

# When the head was pushed: the newest force push or commit push we can see.
function Get-PushedAt($Pr) {
    $times = @()
    foreach ($t in $Pr.timelineItems.nodes) {
        if ($t.__typename -eq 'HeadRefForcePushedEvent') { $times += [datetime]$t.createdAt }
        if ($t.__typename -eq 'PullRequestCommit') {
            $when = if ($t.commit.pushedDate) { $t.commit.pushedDate } else { $t.commit.committedDate }
            if ($when) { $times += [datetime]$when }
        }
    }
    if ($times.Count -eq 0) {
        $c = $Pr.commits.nodes | Select-Object -First 1
        if ($c) { return [datetime]$c.commit.committedDate }
        return $null
    }
    return ($times | Sort-Object | Select-Object -Last 1).ToUniversalTime()
}

# The rows and their flags, from the GraphQL answer. Pure, so the tests can call it.
# $ClearedOf answers when review cleared a PR's head (a time, or $true/$false where the time isn't known):
# live, it's #700's Get-ReviewClearance (the mailbot-review/cleared commit status, which only a writer can
# set; rule 96). $QaOf answers whether QA passed the head: live, Get-QaPass (mailbot-qa/passed, #762).
# Never comment text.
$QaStallMinutes = 20
$UnqueuedMinutes = 10
function Get-SweepRows($Data, [datetime] $At, [scriptblock] $ClearedOf, [scriptblock] $QaOf = $null) {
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
        # The newest ci-ok run (#968), not whichever the API lists last.
        $ciOk = Select-NewestRun @($checks | Where-Object { $_.name -eq 'ci-ok' })
        $ci = 'none'
        if ($ciOk) {
            if ($ciOk.status -ne 'COMPLETED') { $ci = 'running' }
            elseif ($ciOk.conclusion -eq 'SUCCESS') { $ci = 'green' }
            else {
                $ci = 'red'
                $step = Get-FirstFailedStep "$($ciOk.detailsUrl)"
                $flags += if ($step) { "CI-FAIL ($step)" } else { 'CI-FAIL' }
            }
        } elseif ($checks.Count -gt 0) {
            $ci = 'running'
        }
        $pushedAt = Get-PushedAt $pr
        if ($checks.Count -eq 0 -and $pushedAt -and ($At - $pushedAt).TotalMinutes -gt 5) { $flags += 'NO-CI' }

        # Removed from the queue after the last time it was added, with no push since: ejected.
        $queueEvents = @($pr.timelineItems.nodes | Where-Object { $_.__typename -in 'AddedToMergeQueueEvent', 'RemovedFromMergeQueueEvent' } |
                Sort-Object { [datetime]$_.createdAt })
        $lastQueue = $queueEvents | Select-Object -Last 1
        $queued = [bool]$pr.mergeQueueEntry
        if (-not $queued -and $lastQueue -and $lastQueue.__typename -eq 'RemovedFromMergeQueueEvent' -and
            (-not $pushedAt -or [datetime]$lastQueue.createdAt -gt $pushedAt) -and $lastQueue.reason -ne 'merged') {
            $when = ([datetime]$lastQueue.createdAt).ToUniversalTime().ToString('HH:mm')
            $flags += "QUEUE-EJECTED ($($lastQueue.reason) at $when UTC)"
            $ejected = $true
        } else {
            $ejected = $false
        }

        $clearance = & $ClearedOf $pr
        $cleared = [bool]$clearance
        $clearedAt = if ($clearance -is [datetime]) { $clearance.ToUniversalTime() } else { $null }
        $android = [bool]($pr.files.nodes | Where-Object { $_.path -like 'android/*' })
        # QA's pass is its status on this head (#762); a label alone doesn't count.
        # $QaOf may answer with the pass's time (Get-QaPass's At, or a fixture's), which UNQUEUED counts from.
        $qa = if ($QaOf) { & $QaOf $pr } else { $null }
        $qaPassed = [bool]$qa
        $qaAt = if ($qa -is [datetime]) { $qa.ToUniversalTime() } elseif ($qa -is [hashtable] -and $qa.At) { ([datetime]$qa.At).ToUniversalTime() } else { $null }
        $qaDone = -not $android -or $qaPassed
        $wip = $labels -contains 'wip' -or $labels -contains 'hold'

        $waiting = if ($queued) { 'queue' }
            elseif ($conflict -or $ci -eq 'red' -or $ejected) { 'owner' }
            elseif ($wip) { 'owner (wip)' }
            elseif ($ci -eq 'running' -or $ci -eq 'none') { if ($pr.isDraft) { 'CI (draft)' } else { 'CI' } }
            elseif ($pr.isDraft) { 'owner (draft)' }
            elseif (-not $cleared) { 'review' }
            elseif (-not $qaDone) { 'QA' }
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
        # from whichever came later. Without a known clearance time, the green ci-ok alone starts it.
        if ($waiting -eq 'QA') {
            $since = @($clearedAt, $greenAt | Where-Object { $_ }) | Sort-Object | Select-Object -Last 1
            if ($since) {
                $waited = [int]($At - $since).TotalMinutes
                if ($waited -gt $QaStallMinutes) { $flags += "QA-STALL ($waited min)" }
            }
        }

        $idle = [int]($At - ([datetime]$pr.updatedAt).ToUniversalTime()).TotalMinutes
        if ($idle -gt 60 -and $waiting -notin 'queue', 'owner (wip)') { $flags += 'IDLE' }

        if ($cleared) { $notes += 'cleared' }
        if ($android) { $notes += if ($qaDone) { 'QA passed' } else { 'needs QA' } }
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
        }
    }
    return , $rows
}

# Lanes (rule 90), in one table so a lane change is one edit here. The first rule an issue matches gives
# the seats that may take it; an issue no rule matches has no lane and is never suggested.
$Lanes = @(
    @{ Seats = @('dev3'); Rule = 'crypto'; Match = { param($i) $i.Labels -contains 'security' -and "$($i.Title) $($i.Body)" -match '(?i)openpgp|s/mime|\bsmime\b|\bpgp\b' } },
    @{ Seats = @('dev2'); Rule = 'CI YAML or Gradle'; Match = { param($i) $i.Labels -contains 'area:ci' -and "$($i.Body)" -match '\.github/workflows/|\.gradle\b|gradle\.kts|gradle\.properties' } },
    @{ Seats = @('docs'); Rule = 'fleet scripts and docs'; Match = { param($i) $i.Labels -contains 'area:docs' -or ($i.Labels -contains 'area:ci' -and "$($i.Body)" -match 'scripts/fleet/') } },
    @{ Seats = @('dev1', 'dev2', 'dev3'); Rule = 'android'; Match = { param($i) $i.Labels -contains 'area:android' } }
)
$Seats = @('dev1', 'dev2', 'dev3', 'docs', 'qa')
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
# LastPush = seat -> @{ Pr; At }; Unattributed = PR numbers }.
$PushWindow = 20
$OwnerLine = '(?im)^\s*Owner:\s*mailbot\.(dev\d+|docs|qa)\b'
function Get-PrSeat($Pr, [hashtable] $BoardSeat, [string] $Fleet) {
    $n = [int]$Pr.number
    if ($BoardSeat.ContainsKey($n)) { return $BoardSeat[$n] }
    if (-not "$Fleet".Trim() -or "$($Pr.author.login)" -ne $Fleet) { return $null }
    if ($Pr.editor -and "$($Pr.editor.login)" -and "$($Pr.editor.login)" -ne $Fleet) { return $null }
    if ("$($Pr.body)" -match $OwnerLine) { return $Matches[1] }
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
            if (-not $lastPush.ContainsKey($seat) -or $when -gt $lastPush[$seat].At) { $lastPush[$seat] = @{ Pr = $r.PR; At = $when } }
            if (($At - $when).TotalMinutes -le $PushWindow) { & $add $seat "#$($r.PR) pushed $($when.ToString('HH:mm'))" }
        }
        if ("$($r.Waiting)" -like 'owner*' -and $r.Waiting -ne 'owner (wip)') { & $add $seat "#$($r.PR) waits on it ($($r.Waiting))" }
    }
    return @{ Busy = $busy; LastPush = $lastPush; Unattributed = $unattributed; PrSeat = $prSeat }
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
    $last = if ($push) { "last push #$($push.Pr) at $($push.At.ToString('HH:mm'))" } else { 'no open PR on the board' }
    if ($Seat -eq 'qa') { return "no PR in QA or waiting for QA" }
    $why = "no task in progress, no push in $PushWindow min ($last), nothing waiting on it"
    # Recent pushes nobody's seat claims: this seat may be behind one (no board Seat, no Owner line).
    if (@($Signals.Unattributed).Count -gt 0) { $why += "; unattributed recent push: #$(@($Signals.Unattributed) -join ', #')" }
    return $why
}

# Idle seats and, for each idle dev or docs seat, the next item it could take (#738). From the board's
# Seat and Status fields (project write), the PR rows and issue labels (triage); never comment text
# (rule 96).
function Get-SeatRows($Data, $PrRows = @(), $At = [datetime]::UtcNow, [string] $Fleet = '') {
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
                Assigned = @($i.assignees.nodes).Count -gt 0 }
        })
    $taken = @{}
    $rows = @()
    foreach ($seat in $Seats) {
        if ($busy.ContainsKey($seat)) { continue }
        $evidence = Get-IdleEvidence $seat $signals
        if ($seat -eq 'qa') { $rows += [pscustomobject]@{ Seat = $seat; Next = '-'; Why = 'idle'; Evidence = $evidence }; continue }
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
            $why = "oldest free item in lane '$(($Lanes | Where-Object { & $_.Match $next } | Select-Object -First 1).Rule)'"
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

# The hourly report's data block (#974). The lead missed two hourly reports during incidents (12:00 and
# 13:00 on 29 Nov): gathering the data took about 10 minutes, so this prints it and the lead adds the
# judgment. The parts below are pure, for the tests; the live reads are in the main section.
$ReportPrefix = '**mailbot.lead: report'

# The block's last line records where its data ends, so the next window starts there and nothing that
# happens while the lead writes falls between two reports.
$ReportEndMarker = '<!-- pr-sweep report data to {0} -->'
$ReportEndPattern = '<!-- pr-sweep report data to (\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ) -->'

# The marker spec puts in a finished spec comment (#1076); the older form, a comment opening with
# "**mailbot.spec: spec", counts too.
$SpecMarker = '<!-- mailcrane:spec -->'

# Rows for issues and board tasks the lifecycle has dropped (#1076). Rule 96: only data that needs write
# access counts, so a spec comment counts only from $Fleet (the fleet's account) and a PR names an issue only
# if $Fleet opened it; with $Fleet unknown (a fixture without it), nothing from text counts.
# - SPECCED-UNLABELLED: an open issue with a spec comment over 2 hours old and no agent-ready label, nor a
#   label that holds it on purpose ($NotNow, wontfix, duplicate), so no seat can take it;
# - READY-UNDISPATCHED: agent-ready for over 6 hours (by the label's own event; the issue's age when that
#   isn't known), not held, not claimed (a claim assigns it), with no open fleet PR naming it (Closes, Fixes,
#   Resolves or Part of, lists included) and no board item In progress or In review; bugs first, then the
#   oldest, pipeline (area:ci) items marked;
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
                $Fleet -and "$($_.author.login)" -eq $Fleet -and ($body.Contains($SpecMarker) -or $body.StartsWith('**mailbot.spec: spec'))
            } | Sort-Object { [datetime]$_.createdAt } | Select-Object -Last 1)
        if ($spec.Count -eq 0) { continue }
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
        $ready += [pscustomobject]@{ Bug = $labels -contains 'bug'; Hours = $hours; Row = [pscustomobject]@{
                Issue = $n; Flag = 'READY-UNDISPATCHED'
                Detail = "agent-ready $([int][math]::Floor($hours)) h, no PR, no seat$(if ($labels -contains 'area:ci') { ' (pipeline lane)' })$(if ($labels -contains 'bug') { ', a bug' })" } }
    }
    $rows += @($ready | Sort-Object @{ Expression = 'Bug'; Descending = $true }, @{ Expression = 'Hours'; Descending = $true } | ForEach-Object { $_.Row })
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

# The window's start, from the newest report comment on #561 by the fleet's account (rule 96: who wrote
# it, not what it says, decides which comments count) posted before $At: where its data ended (its end
# marker), or, for a report without one, when it was posted. With no report, an hour before $At.
function Get-ReportSince($Comments, [string] $Fleet, [datetime] $At) {
    $at = $At.ToUniversalTime()
    $reports = @($Comments | Where-Object {
            "$($_.user.login)" -and "$($_.user.login)" -eq $Fleet -and "$($_.body)".StartsWith($ReportPrefix) -and
            $null -ne (ConvertTo-ReportUtc $_.created_at) -and (ConvertTo-ReportUtc $_.created_at) -lt $at
        } | Sort-Object { ConvertTo-ReportUtc $_.created_at })
    if ($reports.Count -eq 0) { return $at.AddHours(-1) }
    $last = $reports[-1]
    if ("$($last.body)" -match $ReportEndPattern) {
        $end = [datetime]::ParseExact($Matches[1], "yyyy-MM-dd'T'HH:mm:ss'Z'", [Globalization.CultureInfo]::InvariantCulture,
            [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal)
        if ($end -lt $at) { return $end }
    }
    return ConvertTo-ReportUtc $last.created_at
}

# #917's checkboxes: fleet items start with an issue number, the maintainer's with bold text.
function Get-ChecklistTally([string] $Body) {
    $t = [ordered]@{ FleetDone = 0; FleetAll = 0; MaintainerDone = 0; MaintainerAll = 0 }
    foreach ($line in ("$Body" -split "`r?`n")) {
        if ($line -notmatch '^\s*[-*]\s+\[([ xX])\]\s+(.*)$') { continue }
        $done = $Matches[1] -ne ' '
        $text = $Matches[2]
        if ($text -match '^#\d') { $t.FleetAll++; if ($done) { $t.FleetDone++ } }
        elseif ($text -match '^\*\*') { $t.MaintainerAll++; if ($done) { $t.MaintainerDone++ } }
    }
    return $t
}

# Text from GitHub put into a Markdown table cell: no pipe or line break breaks the table, and no
# @mention notifies anyone when the lead pastes it.
function ConvertTo-ReportCell([string] $Text) {
    return ("$Text" -replace '[\r\n]+', ' ' -replace '\|', '\|' -replace '@', "@$([char]0x200B)").Trim()
}

# A timestamp from GitHub, in UTC, or $null when it's missing or not a time (that entry is skipped).
function ConvertTo-ReportUtc($Value) {
    if (-not $Value) { return $null }
    try { return ([datetime]$Value).ToUniversalTime() } catch { return $null }
}

# A JSON list from gh as separate items: Windows PowerShell's ConvertFrom-Json passes a whole array down
# the pipeline as one object, so filters would see one item with array-valued fields.
function ConvertFrom-JsonList($Raw) {
    if (-not $Raw) { return , @() }
    return , @(($Raw | ConvertFrom-Json) | ForEach-Object { $_ })
}

function Format-ReportTime([datetime] $T, [string] $Format = 'd MMM HH:mm') {
    return $T.ToUniversalTime().ToString($Format, [Globalization.CultureInfo]::InvariantCulture)
}

# The data block, as lines. $Merged: number, title, mergedAt. $Runs: workflowName, status, conclusion,
# createdAt. $Rows: Get-SweepRows' rows. $PrSeat: PR number to seat. $Offline: SEATS OFFLINE's rows.
function Format-SweepReport([datetime] $Since, [datetime] $At, $Merged, $Runs, $Tally, $Rows, [hashtable] $PrSeat, $Offline, [bool] $OwnersKnown = $true) {
    $since = $Since.ToUniversalTime()
    $at = $At.ToUniversalTime()
    $out = [System.Collections.Generic.List[string]]::new()
    $out.Add("$ReportPrefix, $(Format-ReportTime $at) UTC (hourly)**")
    $out.Add('')
    $out.Add("Data from ``pr-sweep.ps1 -Report``, $(Format-ReportTime $since)-$(Format-ReportTime $at 'HH:mm') UTC (since the last report's data). The lead adds the headline and the judgment lines.")
    $out.Add('')
    $out.Add('### Headline')
    $out.Add('- _(the lead)_')
    $out.Add("- Alpha checklist (#917): fleet items **$($Tally.FleetDone) of $($Tally.FleetAll) done**; maintainer items $($Tally.MaintainerDone) of $($Tally.MaintainerAll).")
    $out.Add('')

    $inWindow = { param($v) $t = ConvertTo-ReportUtc $v; $null -ne $t -and $t -ge $since -and $t -le $at }
    $merged = @($Merged | Where-Object { $_ -and (& $inWindow $_.mergedAt) } | Sort-Object { ConvertTo-ReportUtc $_.mergedAt })
    $out.Add("### Merged since $(Format-ReportTime $since 'HH:mm') ($($merged.Count))")
    if ($merged.Count -eq 0) { $out.Add('None.') } else {
        $out.Add('| PR | Title |')
        $out.Add('|---|---|')
        foreach ($m in $merged) { $out.Add("| #$($m.number) | $(ConvertTo-ReportCell $m.title) |") }
    }
    $out.Add('')

    $runs = @($Runs | Where-Object { $_ -and (& $inWindow $_.createdAt) })
    $going = @($runs | Where-Object { "$($_.status)" -ne 'completed' })
    $done = @($runs | Where-Object { "$($_.status)" -eq 'completed' })
    $failed = @($done | Where-Object { "$($_.conclusion)" -in 'failure', 'timed_out', 'startup_failure' })
    $cancelled = @($done | Where-Object { "$($_.conclusion)" -eq 'cancelled' })
    $ok = @($done | Where-Object { "$($_.conclusion)" -eq 'success' })
    $out.Add('### CI in the window')
    $out.Add("- $($runs.Count) Actions runs: $($ok.Count) succeeded, $($failed.Count) failed, $($cancelled.Count) cancelled, $($going.Count) still going; the rest skipped or neutral.")
    $bad = @(@($failed) + @($cancelled) | Group-Object { "$($_.workflowName)" } | Sort-Object Count -Descending)
    if ($bad.Count -gt 0) {
        $parts = foreach ($g in $bad) {
            $f = @($g.Group | Where-Object { "$($_.conclusion)" -ne 'cancelled' }).Count
            $c = $g.Count - $f
            "$(ConvertTo-ReportCell $g.Name) ($f failed, $c cancelled)"
        }
        $out.Add("- Failed or cancelled, by workflow: $($parts -join '; ').")
    }
    $out.Add('')

    $open = @($Rows | Sort-Object { [int]$_.PR })
    $out.Add("### In flight ($($open.Count) open)")
    if (-not $OwnersKnown) { $out.Add('_Owners need the project board, which this run didn''t read (-NoBoard), so they show as ?._') }
    if ($open.Count -eq 0) { $out.Add('None.') } else {
        $out.Add('| PR | Stage | Waiting on | Owner |')
        $out.Add('|---|---|---|---|')
        foreach ($p in $open) {
            $stage = @()
            if ($p.Draft) { $stage += 'draft' }
            $stage += "CI $($p.CI)"
            if ($p.Notes) { $stage += $p.Notes }
            if ($p.Flags) { $stage += $p.Flags }
            $owner = if ($PrSeat -and $PrSeat.ContainsKey([int]$p.PR)) { $PrSeat[[int]$p.PR] } else { '?' }
            $out.Add("| #$($p.PR) $(ConvertTo-ReportCell $p.Title) | $(ConvertTo-ReportCell ($stage -join ', ')) | $($p.Waiting) | $owner |")
        }
    }
    $out.Add('')

    $out.Add('### Waits')
    foreach ($who in 'review', 'QA') {
        $w = @($open | Where-Object { $_.Waiting -eq $who } | Sort-Object { [int]$_.Idle } -Descending)
        $line = if ($w.Count -eq 0) { 'none' } else { "$($w.Count); oldest #$($w[0].PR), $($w[0].Idle) min since its last activity" }
        $out.Add("- Waiting on ${who}: $line.")
    }
    $off = @($Offline | Where-Object { $_ })
    $out.Add("- Seats offline: $(if ($off.Count -eq 0) { 'none' } else { @($off | ForEach-Object { "$($_.Seat) ($($_.LastSeen))" }) -join '; ' }).")
    $out.Add('')
    $out.Add('### Decisions / new rules')
    $out.Add('- _(the lead)_')
    $out.Add('')
    $out.Add('### Problems & fixes')
    $out.Add('- _(the lead)_')
    $out.Add('')
    $out.Add(($ReportEndMarker -f (Format-ReportTime $at "yyyy-MM-dd'T'HH:mm:ss'Z'")))
    return , $out.ToArray()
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

. (Join-Path $PSScriptRoot 'review-clearance.ps1')
. (Join-Path $PSScriptRoot 'board-route.ps1')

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
$clearedOf = if ($Json) {
    # A fixture's clearance: its time when given (clearedAt), otherwise clearedAtHead's true or false.
    { param($pr) if ($pr.clearedAt) { [datetime]$pr.clearedAt } else { [bool]$pr.clearedAtHead } }
} else {
    # The fleet's account, which sets review's status: MERGE_FLEET_ACCOUNT, or who gh is signed in as.
    $account = if ($env:MERGE_FLEET_ACCOUNT) { $env:MERGE_FLEET_ACCOUNT } else { "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim() }
    # Without it no clearance can be checked (#830): stop rather than show every PR as uncleared.
    if (-not "$account".Trim()) { Write-Output "pr-sweep: can't tell the fleet's account (set MERGE_FLEET_ACCOUNT or sign gh in)."; exit 2 }
    { param($pr) Get-ReviewClearance $Repo $pr.headRefOid $account }.GetNewClosure()
}
$qaOf = if ($Json) {
    # A fixture's QA pass: qaPassedAtHead, or (older fixtures) the qa-verified or qa-light label.
    { param($pr) if ($pr.qaPassedAt) { [datetime]$pr.qaPassedAt } else { [bool]$pr.qaPassedAtHead -or @($pr.labels.nodes | Where-Object { $_.name -in 'qa-verified', 'qa-light' }).Count -gt 0 } }
} else {
    { param($pr) Get-QaPass $Repo $pr.headRefOid $account }.GetNewClosure()
}
$rows = Get-SweepRows $data $Now.ToUniversalTime() $clearedOf $qaOf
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
$issues = @(Get-IssueRows $data $Now.ToUniversalTime() $stateOf) + @(Get-LifecycleRows $data $Now.ToUniversalTime() $fleetLogin)
$seatRows = if ($NoBoard) { @() } else { Get-SeatRows $data $rows $Now.ToUniversalTime() $fleetLogin }
$signals = if ($NoBoard) { @{ Busy = @{}; Unattributed = @() } } else { Get-SeatSignals $data $rows $Now.ToUniversalTime() $fleetLogin }
$atWork = $signals.Busy
$gaps = if ($NoBoard) { @() } else { Get-BoardGaps $data }
$decisions = Get-DecisionRows $data $Now.ToUniversalTime()
$clashes = Get-MigrationClashes $data
$stale = @($decisions | Where-Object { $_.Flag })

# Rule 119 (#951): expected seats with no running process, from seat-memory.ps1's own functions. Loaded in
# a child scope: dot-sourcing it here would run its param() block in this scope and reset same-named
# variables ($Now, $ProcessFile) to its defaults.
$offline = @()
if ($ProcessFile -or (-not $Json -and -not $NoBoard -and -not $env:GITHUB_ACTIONS)) {
    $ExpectedSeats = @($ExpectedSeats | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $stateFile = if ($SeatStateFile) { $SeatStateFile } else { Get-SeatStateFile "$(& git rev-parse --path-format=absolute --git-common-dir 2>$null)" }
    $offline = @(& {
            # Names that seat-memory.ps1's own param() block doesn't use, which the dot-source would reset.
            param($SeatLib, $SeatProcs, $WantSeats, $SeatState)
            $env:MAILCRANE_SEAT_MEMORY_LIB = '1'
            try { . $SeatLib } finally { Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB -ErrorAction SilentlyContinue }
            foreach ($m in (Get-MissingSeats (Get-FleetProcessList $SeatProcs) $WantSeats)) {
                $seen = Get-SeatLastSeen $SeatState $m
                [pscustomobject]@{ Seat = $m; LastSeen = if ($seen) { "last seen $($seen.ToString('HH:mm')) UTC $($seen.ToString('yyyy-MM-dd'))" } else { 'not seen by seat-memory' } }
            }
        } (Join-Path $PSScriptRoot 'seat-memory.ps1') $ProcessFile $ExpectedSeats $stateFile)
}

if ($Report) {
    $at = $Now.ToUniversalTime()
    if ($Json) {
        $rep = $data.report
        $since = Get-ReportSince @($rep.comments) $fleetLogin $at
        $merged = @($rep.merged); $runs = @($rep.runs); $checklist = "$($rep.checklist)"
    } else {
        # #561's newest 50 comments (the REST list is oldest first, so one page can end before the newest
        # report), in the REST shape Get-ReportSince reads.
        $commentQuery = 'query($o: String!, $n: String!) { repository(owner: $o, name: $n) { issue(number: 561) { comments(last: 50) { nodes { author { login } createdAt body } } } } }'
        $owner, $name = $Repo.Split('/', 2)
        $recentRaw = Invoke-Gh @('api', 'graphql', '-f', "query=$commentQuery", '-f', "o=$owner", '-f', "n=$name")
        $recent = if ($recentRaw) {
            @(($recentRaw | ConvertFrom-Json).data.repository.issue.comments.nodes | ForEach-Object {
                    [pscustomobject]@{ user = @{ login = "$($_.author.login)" }; created_at = $_.createdAt; body = $_.body } })
        }
        $since = Get-ReportSince @($recent) $fleetLogin $at
        $sinceIso = Format-ReportTime $since "yyyy-MM-dd'T'HH:mm:ss'Z'"
        $mergedRaw = Invoke-Gh @('pr', 'list', '--repo', $Repo, '--state', 'merged', '--search', "merged:>=$sinceIso", '--limit', '200', '--json', 'number,title,mergedAt')
        $merged = ConvertFrom-JsonList $mergedRaw
        $runsRaw = Invoke-Gh @('run', 'list', '--repo', $Repo, '--created', ">=$sinceIso", '--limit', '1000', '--json', 'workflowName,status,conclusion,createdAt')
        $runs = ConvertFrom-JsonList $runsRaw
        $issueRaw = Invoke-Gh @('api', "repos/$Repo/issues/917")
        $checklist = if ($issueRaw) { "$(($issueRaw | ConvertFrom-Json).body)" } else { '' }
        if (-not $recentRaw -or $null -eq $mergedRaw -or $null -eq $runsRaw -or -not $issueRaw) {
            # Not on stdout: the block is pasted as printed, and must start with the report's prefix.
            Write-Warning "pr-sweep: can't read part of the report's data from GitHub; check the block before posting it."
        }
    }
    $prSeat = if ($signals.PrSeat) { $signals.PrSeat } else { @{} }
    Format-SweepReport $since $at $merged $runs (Get-ChecklistTally $checklist) $rows $prSeat $offline (-not $NoBoard) | Write-Output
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
        migrationClashes = @($clashes)
    } | ConvertTo-Json -Depth 8 | Write-Output
    exit 0
}

$rows | Format-Table -AutoSize -Wrap PR, Title, Merge, CI, Notes, Waiting, Idle, Flags | Out-String -Width 220 | Write-Output
if ($issues.Count -gt 0) {
    $issues | Format-Table -AutoSize Issue, Flag, Detail | Out-String -Width 220 | Write-Output
}
if ($clashes.Count -gt 0) {
    Write-Output 'MIGRATION CLASH (store migrations apply in order; rule 126):'
    $clashes | Format-Table -AutoSize -Wrap Number, PRs, Detail | Out-String -Width 220 | Write-Output
}
if ($offline.Count -gt 0) {
    # Before idle seats: a seat that isn't running can't take anything (rule 119).
    Write-Output "SEATS OFFLINE (no running process; rule 119): $(@($offline | ForEach-Object { "$($_.Seat) ($($_.LastSeen))" }) -join '; ')"
}
if ($seatRows.Count -gt 0) {
    Write-Output 'IDLE SEATS (suggestions only; the lead dispatches):'
    $seatRows | Format-Table -AutoSize -Wrap Seat, Evidence, Next, Why | Out-String -Width 220 | Write-Output
}
if ($atWork.Count -gt 0 -or @($signals.Unattributed).Count -gt 0) {
    # Each busy seat's newest evidence (rule 114), so a wrong idle call can be checked at a glance.
    $line = @($Seats | Where-Object { $atWork.ContainsKey($_) } | ForEach-Object { "${_}: $(@($atWork[$_]) -join ', ')" }) -join '; '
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
# The Synapse bus (#883): up, restarted (post the alert line it prints), or down.
$busDown = $false
if (-not $NoBus -and -not $Json -and -not $env:GITHUB_ACTIONS) {
    $busOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'bus-watchdog.ps1')
    $busCode = $LASTEXITCODE
    $busOut | ForEach-Object { Write-Output $_ }
    $busDown = $busCode -ne 0
}
# The disk (#1067): DISK LOW under 50 GB, a sweep started by itself under 30 GB, DISK CRITICAL under 10 GB.
$diskLow = $false
# -DiskFreeGB (the tests) runs it anywhere, CI included; otherwise only a table sweep on this machine.
if (-not $NoDisk -and ($DiskFreeGB -ge 0 -or (-not $Json -and $Out -eq 'table' -and -not $env:GITHUB_ACTIONS))) {
    $diskArgs = @(if ($DiskFreeGB -ge 0) { '-FreeGB', "$DiskFreeGB" })
    $diskOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'disk-watch.ps1') @diskArgs
    $diskCode = $LASTEXITCODE
    $diskOut | ForEach-Object { Write-Output $_ }
    # 10 is low; any other failure is the check itself breaking, shown as such rather than as a silent flag.
    if ($diskCode -eq 10) { $diskLow = $true }
    elseif ($diskCode -ne 0) { Write-Output "DISK CHECK ERROR: disk-watch.ps1 exited $diskCode; run it by hand to see why."; $diskLow = $true }
}
Write-Output "pr-sweep: $($rows.Count) open, $($flagged.Count) flagged; $($issues.Count) issue(s) flagged; $($offline.Count) seat(s) offline; $($seatRows.Count) idle seat(s); $($decisions.Count) decision(s), $($stale.Count) stale; $($gaps.Count) board gap(s); $($clashes.Count) migration clash(es)."
if ($flagged.Count -gt 0 -or $issues.Count -gt 0 -or $stale.Count -gt 0 -or $busDown -or $diskLow -or $offline.Count -gt 0 -or $clashes.Count -gt 0) { exit 1 }
exit 0
