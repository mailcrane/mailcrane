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
    [switch] $NoBoard,
    # Skip the Synapse bus check (bus-watchdog.ps1, #883). It's skipped anyway with -Json, -Out json and in CI.
    [switch] $NoBus,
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
query($o: String!, $n: String!) {
  repository(owner: $o, name: $n) {
    pullRequests(states: OPEN, first: 100, orderBy: {field: CREATED_AT, direction: ASC}) {
      nodes {
        number title body isDraft headRefOid baseRefName mergeable mergeStateStatus updatedAt
        author { login } editor { login }
        labels(first: 30) { nodes { name } }
        files(first: 100) { nodes { path } }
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
    readyIssues: issues(states: OPEN, labels: ["agent-ready"], first: 100, orderBy: {field: CREATED_AT, direction: ASC}) {
      nodes { number title body createdAt assignees(first: 5) { nodes { login } } labels(first: 30) { nodes { name } } }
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
$boardPart = "  organization(login: `$o) {`n    projectV2(number: 1) {`n      $($boardItems.Replace('__AFTER__', ''))`n    }`n  }"
# Without the board (#689's website build reads this with GITHUB_TOKEN, which can't see the project).
$query = $query.Replace('__BOARD__', $(if ($NoBoard) { '' } else { $boardPart }))
# One further page of the board, after a cursor.
$boardPageQuery = "query(`$o: String!, `$after: String!) {`n  organization(login: `$o) {`n    projectV2(number: 1) {`n      $($boardItems.Replace('__AFTER__', ', after: $after'))`n    }`n  }`n}"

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
    return @{ Busy = $busy; LastPush = $lastPush; Unattributed = $unattributed }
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

. (Join-Path $PSScriptRoot 'review-clearance.ps1')

if ($env:PR_SWEEP_LIB) { return }

if ($Json) {
    $data = Get-Content -Raw -LiteralPath $Json | ConvertFrom-Json
} else {
    $owner, $name = $Repo.Split('/', 2)
    # The query goes in a file: a multi-line argument doesn't survive Windows PowerShell's native calls.
    $queryFile = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($queryFile, $query)
    try {
        $raw = Invoke-Gh @('api', 'graphql', '-F', "query=@$queryFile", '-f', "o=$owner", '-f', "n=$name")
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
$issues = Get-IssueRows $data $Now.ToUniversalTime() $stateOf
$fleetLogin = if ($Json) { "$env:MERGE_FLEET_ACCOUNT" } else { "$account" }
$seatRows = if ($NoBoard) { @() } else { Get-SeatRows $data $rows $Now.ToUniversalTime() $fleetLogin }
$signals = if ($NoBoard) { @{ Busy = @{}; Unattributed = @() } } else { Get-SeatSignals $data $rows $Now.ToUniversalTime() $fleetLogin }
$atWork = $signals.Busy
$gaps = if ($NoBoard) { @() } else { Get-BoardGaps $data }
$decisions = Get-DecisionRows $data $Now.ToUniversalTime()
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
    } | ConvertTo-Json -Depth 8 | Write-Output
    exit 0
}

$rows | Format-Table -AutoSize -Wrap PR, Title, Merge, CI, Notes, Waiting, Idle, Flags | Out-String -Width 220 | Write-Output
if ($issues.Count -gt 0) {
    $issues | Format-Table -AutoSize Issue, Flag, Detail | Out-String -Width 220 | Write-Output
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
Write-Output "pr-sweep: $($rows.Count) open, $($flagged.Count) flagged; $($issues.Count) issue(s) flagged; $($offline.Count) seat(s) offline; $($seatRows.Count) idle seat(s); $($decisions.Count) decision(s), $($stale.Count) stale; $($gaps.Count) board gap(s)."
if ($flagged.Count -gt 0 -or $issues.Count -gt 0 -or $stale.Count -gt 0 -or $busDown -or $offline.Count -gt 0) { exit 1 }
exit 0
