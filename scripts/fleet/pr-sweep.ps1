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
- review: cleared at the head, through a GitHub review or a mailbot.review comment naming the head SHA;
- QA (qa-verified, for a PR that touches android/), wip and hold labels;
- who it's waiting on, and how many minutes since anything happened;
- the merge queue: in it, or removed from it (with GitHub's reason) since the last push.

Flags: CONFLICT, CI-FAIL (with the step), NO-CI (the head has had no CI for over 5 minutes),
QUEUE-EJECTED, IDLE (over 60 minutes with no activity, while waiting on someone), and READY-TO-QUEUE
(cleared at the head, green, QA done or not needed, not queued).

A second table flags issues whose state disagrees with merged work (#716), reporting only:
ISSUE-OPEN-AFTER-MERGE (a merged PR into website or a stacked parent closes it, but it's open) and
ISSUE-CLOSED-WITHOUT-FIX (closed as completed in the last 7 days while the PRs linked to close it are
all unmerged).

Exit code: 0 with no flags, 1 when any row has one, 2 when GitHub can't be read.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER Json
Read the GraphQL answer from this file instead of calling GitHub, and skip the jobs calls (for tests).

.EXAMPLE
scripts/fleet/pr-sweep.ps1
#>
param(
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $Json,
    [datetime] $Now = [datetime]::UtcNow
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
        number title isDraft headRefOid mergeable mergeStateStatus updatedAt
        labels(first: 30) { nodes { name } }
        files(first: 100) { nodes { path } }
        mergeQueueEntry { state position }
        reviews(last: 30) { nodes { state commit { oid } submittedAt } }
        comments(last: 40) { nodes { body createdAt } }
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
                  nodes { ... on CheckRun { name status conclusion detailsUrl startedAt } }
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
  }
}
'@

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

# Cleared at the head: an approving review on it, or a mailbot.review comment that names its SHA
# (7 or more characters) and says it's cleared or has no findings.
function Test-ClearedAtHead($Pr) {
    $head = "$($Pr.headRefOid)"
    foreach ($r in $Pr.reviews.nodes) {
        if ($r.state -eq 'APPROVED' -and $r.commit.oid -eq $head) { return $true }
    }
    $short = $head.Substring(0, [Math]::Min(7, $head.Length))
    foreach ($c in $Pr.comments.nodes) {
        $body = "$($c.body)"
        if ($body -notmatch '^\*\*mailbot\.review') { continue }
        if ($body -notmatch [regex]::Escape($short)) { continue }
        if ($body -match '(?i)\bcleared\b|no findings') { return $true }
    }
    return $false
}

# The rows and their flags, from the GraphQL answer. Pure, so the tests can call it.
function Get-SweepRows($Data, [datetime] $At) {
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
        $ciOk = @($checks | Where-Object { $_.name -eq 'ci-ok' }) | Select-Object -Last 1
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

        $cleared = Test-ClearedAtHead $pr
        $android = [bool]($pr.files.nodes | Where-Object { $_.path -like 'android/*' })
        $qaDone = -not $android -or ($labels -contains 'qa-verified')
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

        $idle = [int]($At - ([datetime]$pr.updatedAt).ToUniversalTime()).TotalMinutes
        if ($idle -gt 60 -and $waiting -notin 'queue', 'owner (wip)') { $flags += 'IDLE' }

        if ($cleared) { $notes += 'cleared' }
        if ($android) { $notes += if ($qaDone) { 'qa-verified' } else { 'needs QA' } }
        $rows += [pscustomobject]@{
            PR = $pr.number
            Title = if ($pr.title.Length -gt 44) { $pr.title.Substring(0, 43) + '...' } else { $pr.title }
            Merge = "$($pr.mergeStateStatus)".ToLowerInvariant()
            CI = $ci
            Notes = $notes -join ', '
            Waiting = $waiting
            Idle = $idle
            Flags = $flags -join '; '
        }
    }
    return , $rows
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
}
$rows = Get-SweepRows $data $Now.ToUniversalTime()
$rows | Format-Table -AutoSize -Wrap PR, Title, Merge, CI, Notes, Waiting, Idle, Flags | Out-String -Width 220 | Write-Output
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
if ($issues.Count -gt 0) {
    $issues | Format-Table -AutoSize Issue, Flag, Detail | Out-String -Width 220 | Write-Output
}
Write-Output "pr-sweep: $($rows.Count) open, $($flagged.Count) flagged; $($issues.Count) issue(s) flagged."
if ($flagged.Count -gt 0 -or $issues.Count -gt 0) { exit 1 }
exit 0
