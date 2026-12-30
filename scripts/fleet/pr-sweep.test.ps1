<#
.SYNOPSIS
Tests pr-sweep.ps1 (#687) on a fixture of open PRs shaped like today's: a PR ejected from the merge
queue for a conflict (#619 at 17:29), a red run whose jobs all read "cancelled" (#679), conflicts, a
head with no CI, a PR cleared in a review comment and waiting for the lead (#671), and quiet ones.

.EXAMPLE
scripts/fleet/pr-sweep.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$env:PR_SWEEP_LIB = '1'
. (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json 'unused'
Remove-Item Env:\PR_SWEEP_LIB
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$now = [datetime]::Parse('2026-11-28T19:30:00Z').ToUniversalTime()
$head = 'abcdef1234567890abcdef1234567890abcdef12'
function New-Pr {
    param([int] $Number, [string] $Merge = 'CLEAN', [string] $Mergeable = 'MERGEABLE', [bool] $Draft = $false,
        [string[]] $Labels = @('fleet'), [string[]] $Files = @('core/src/lib.rs'), $Checks = $null,
        [object[]] $Timeline = @(), $Queue = $null, [object[]] $Comments = @(), [object[]] $Reviews = @(),
        [string] $Updated = '2026-11-28T19:25:00Z', [string] $Pushed = '2026-11-28T19:00:00Z', [bool] $Cleared = $false,
        [string] $ClearedAt = '', [bool] $QaPassed = $false, [string] $Head = $head, [object[]] $Suites = $null)
    if ($null -eq $Checks) {
        $Checks = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/2' })
    }
    @{
        number = $Number; title = "PR $Number"; isDraft = $Draft; headRefOid = $Head
        mergeable = $Mergeable; mergeStateStatus = $Merge; updatedAt = $Updated
        labels = @{ nodes = @($Labels | ForEach-Object { @{ name = $_ } }) }
        files = @{ nodes = @($Files | ForEach-Object { @{ path = $_ } }) }
        mergeQueueEntry = $Queue
        clearedAtHead = $Cleared
        clearedAt = $ClearedAt
        qaPassedAtHead = $QaPassed
        # Present so the tests show they're ignored: text never clears anything (rule 96).
        reviews = @{ nodes = $Reviews }
        comments = @{ nodes = $Comments }
        # GitHub returns pushedDate as null now (#1822); the push time comes from the head's CI run ($Suites).
        timelineItems = @{ nodes = @(@{ __typename = 'PullRequestCommit'; commit = @{ committedDate = $Pushed; pushedDate = $null } }) + $Timeline }
        commits = @{ nodes = @(@{ commit = @{ committedDate = $Pushed; checkSuites = @{ nodes = @($Suites) }; statusCheckRollup = @{ contexts = @{ nodes = $Checks } } } }) }
    }
}

$cleared = @{ body = "**mailbot.review:** #671 abcdef1 (alpha guide): no findings. Cleared."; createdAt = '2026-11-28T19:02:00Z' }
$prs = @(
    # 1. Ejected from the queue for a conflict after the last push (#619).
    (New-Pr 619 -Timeline @(
        @{ __typename = 'AddedToMergeQueueEvent'; createdAt = '2026-11-28T17:28:45Z' },
        @{ __typename = 'RemovedFromMergeQueueEvent'; createdAt = '2026-11-28T17:29:00Z'; reason = 'merge_conflict' }
    ) -Pushed '2026-11-28T17:00:00Z' -Cleared $true),
    # 2. ci-ok red; every job reads cancelled after the fast fail (#679).
    (New-Pr 679 -Checks @(
        @{ name = 'android-test'; status = 'COMPLETED'; conclusion = 'CANCELLED' },
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/9/job/1' }
    )),
    # 3. A conflict.
    (New-Pr 572 -Merge 'DIRTY' -Mergeable 'CONFLICTING'),
    # 4. Pushed 20 minutes ago and no CI at all (rule 76).
    (New-Pr 543 -Checks @() -Pushed '2026-11-28T19:10:00Z'),
    # 5. Cleared in a review comment naming the head, green, no android/: ready to queue (#671).
    (New-Pr 671 -Cleared $true),
    # 6. Cleared, but it touches android/ and has no qa-verified: waiting on QA, not ready.
    (New-Pr 648 -Files @('android/app/src/main/x.kt') -Cleared $true),
    # 7. The same with qa-verified: ready.
    (New-Pr 630 -Files @('android/app/src/main/x.kt') -Labels @('fleet', 'qa-verified') -Cleared $true),
    # 8. A clearing comment, even naming the head, isn't a clearance (rule 96): waiting on review.
    (New-Pr 684 -Comments @($cleared)),
    # 9. Nor is an approving GitHub review: only review's commit status counts.
    (New-Pr 690 -Reviews @(@{ state = 'APPROVED'; commit = @{ oid = $head }; submittedAt = '2026-11-28T19:00:00Z' })),
    # 10. In the queue: nothing to do.
    (New-Pr 644 -Queue @{ state = 'QUEUED'; position = 1 } -Cleared $true),
    # 11. A wip design draft, quiet for 3 hours: not idle-flagged.
    (New-Pr 674 -Draft $true -Labels @('fleet', 'wip') -Updated '2026-11-28T16:30:00Z'),
    # 12. Ready for review, nobody has looked for 2 hours: idle.
    (New-Pr 662 -Updated '2026-11-28T17:30:00Z'),
    # 13. Removed from the queue, then pushed again: not ejected any more.
    (New-Pr 641 -Timeline @(
        @{ __typename = 'AddedToMergeQueueEvent'; createdAt = '2026-11-28T17:00:00Z' },
        @{ __typename = 'RemovedFromMergeQueueEvent'; createdAt = '2026-11-28T17:05:00Z'; reason = 'merge_conflict' }
    ) -Pushed '2026-11-28T18:00:00Z')
)
# #1119: fast-fail cancelled the run after android-test failed; and a run cancelled with nothing failed. ci-ok
# ends FAILURE in both, as it does in this workflow (if: always()), so the other jobs decide (#1125 review).
$prs += (New-Pr 1201 -Checks @(
        @{ name = 'android-test'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/77/job/1' },
        @{ name = 'lint'; status = 'COMPLETED'; conclusion = 'CANCELLED'; detailsUrl = 'https://github.com/o/n/actions/runs/77/job/2' },
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/77/job/3' }))
$prs += (New-Pr 1202 -Checks @(
        @{ name = 'lint'; status = 'COMPLETED'; conclusion = 'CANCELLED'; detailsUrl = 'https://github.com/o/n/actions/runs/78/job/1' },
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/78/job/2' }))
$prs += (New-Pr 1203 -Checks @(
        @{ name = 'android-test'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/79/job/1' },
        @{ name = 'lint'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/79/job/2' },
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/79/job/3' }))
$prs += (New-Pr 1204 -Checks @(
        @{ name = 'label'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/80/job/1' },
        @{ name = 'lint'; status = 'COMPLETED'; conclusion = 'CANCELLED'; detailsUrl = 'https://github.com/o/n/actions/runs/80/job/4' },
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/80/job/2' }))
# #1616: auto-ready marked it ready on a green ready-gate, then a Windows shard failed: ci-ok is red and the
# flag names the Windows job, never ready-gate. Then ready-gate failed too (listed first): still the build job.
$prs += (New-Pr 1616 -Checks @(
        @{ name = 'ready-gate'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/81/job/1' },
        @{ name = 'auto-ready'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/81/job/2' },
        @{ name = 'windows (1/2)'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/81/job/3' },
        @{ name = 'windows (2/2)'; status = 'COMPLETED'; conclusion = 'CANCELLED'; detailsUrl = 'https://github.com/o/n/actions/runs/81/job/4' },
        @{ name = 'test'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/81/job/5' },
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/81/job/6' }))
$prs += (New-Pr 1617 -Checks @(
        @{ name = 'ready-gate'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/82/job/1' },
        @{ name = 'windows-lint'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/82/job/2' },
        @{ name = 'test'; status = 'COMPLETED'; conclusion = 'CANCELLED'; detailsUrl = 'https://github.com/o/n/actions/runs/82/job/3' },
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/82/job/4' }))
$data = @{ data = @{ repository = @{ pullRequests = @{ nodes = $prs } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$rows = Get-SweepRows $data $now { param($pr) [bool]$pr.clearedAtHead } { param($pr) [bool]$pr.qaPassedAtHead -or @($pr.labels.nodes | Where-Object { $_.name -in 'qa-verified', 'qa-light' }).Count -gt 0 }
function Row([int] $N) { $rows | Where-Object { $_.PR -eq $N } }

Check ((Row 619).Flags -match 'QUEUE-EJECTED \(merge_conflict at 17:29 UTC\)') "#619's ejection is flagged with its reason and time (got '$((Row 619).Flags)')"
Check ((Row 619).Flags -notmatch 'READY-TO-QUEUE') 'an ejected PR is not also ready to queue'
Check ((Row 679).Flags -match 'CI-FAIL' -and (Row 679).CI -eq 'red' -and (Row 679).Waiting -eq 'owner') "#679's red ci-ok is CI-FAIL, waiting on its owner (got '$((Row 679).Flags)')"
Check ((Row 1201).CI -eq 'red' -and (Row 1201).Flags -match 'CI-FAIL \(android-test\)' -and (Row 1201).Waiting -eq 'owner') "#1119: a run fast-fail cancelled after android-test failed is CI-FAIL naming android-test (got CI '$((Row 1201).CI)', flags '$((Row 1201).Flags)')"
Check ((Row 1202).CI -eq 'cancelled' -and (Row 1202).Flags -match 'CI-CANCELLED' -and (Row 1202).Flags -notmatch 'CI-FAIL' -and (Row 1202).Waiting -eq 'owner') "#1119: a run cancelled with no failed job is CI-CANCELLED, not CI-FAIL (got CI '$((Row 1202).CI)', flags '$((Row 1202).Flags)')"
Check ("$((Row 1203).Flags)" -match 'CI-FAIL \(android-test\)' -and "$((Row 1203).Flags)" -notmatch 'lint') "#1119: with two failed jobs the flag names one, not both run together (got '$((Row 1203).Flags)')"
Check ((Row 1204).CI -eq 'cancelled' -and "$((Row 1204).Flags)" -notmatch 'CI-FAIL') "#1119: a failed helper job (the labeller) in a cancelled run isn't a CI failure (got CI '$((Row 1204).CI)', flags '$((Row 1204).Flags)')"
Check ((Row 1616).CI -eq 'red' -and "$((Row 1616).Flags)" -match 'CI-FAIL \(windows \(1/2\)\)') "#1616: a Windows shard failing after auto-ready is CI-FAIL naming it (got CI '$((Row 1616).CI)', flags '$((Row 1616).Flags)')"
Check ((Row 1617).CI -eq 'red' -and "$((Row 1617).Flags)" -match 'CI-FAIL \(windows-lint\)' -and "$((Row 1617).Flags)" -notmatch 'ready-gate') "#1616: a failed ready-gate is a summary, not the cause; the flag names windows-lint (got '$((Row 1617).Flags)')"
Check ((Row 572).Flags -match 'CONFLICT' -and (Row 572).Waiting -eq 'owner') 'a conflict is flagged, waiting on its owner'
Check ((Row 543).Flags -match 'NO-CI') 'a head with no CI for 20 minutes is NO-CI'
Check ((Row 671).Flags -match 'READY-TO-QUEUE' -and (Row 671).Waiting -eq 'lead') "a comment clearance at the head, green, makes #671 READY-TO-QUEUE (got '$((Row 671).Flags)')"
Check ((Row 648).Waiting -eq 'QA' -and (Row 648).Flags -notmatch 'READY') 'cleared android/ work without qa-verified waits on QA'
Check ((Row 630).Flags -match 'READY-TO-QUEUE') 'cleared android/ work with qa-verified is ready to queue'
Check ((Row 684).Waiting -eq 'review') 'a clearing comment is not a clearance (rule 96)'
Check ((Row 690).Waiting -eq 'review' -and (Row 690).Flags -notmatch 'READY') 'an approving review is not a clearance either'
Check ((Row 644).Waiting -eq 'queue' -and -not (Row 644).Flags) 'a queued PR has no flags'
Check ((Row 674).Waiting -eq 'owner (wip)' -and -not (Row 674).Flags) 'a quiet wip draft is not flagged idle'
Check ((Row 662).Flags -match 'IDLE' -and (Row 662).Waiting -eq 'review') 'two hours waiting on review is IDLE'
Check ((Row 641).Flags -notmatch 'QUEUE-EJECTED') 'a push after the removal clears the ejection'

# #716's issue flags, read-only.
function New-Closed([int] $N, [string] $Reason = 'COMPLETED', [string] $At = '2026-11-28T18:00:00Z', [object[]] $Events = @()) {
    @{ number = $N; title = "issue $N"; stateReason = $Reason; closedAt = $At; timelineItems = @{ nodes = $Events } }
}
$byHand = @{ __typename = 'ClosedEvent'; closer = $null }
$issueData = @{
    data = @{ repository = @{
            mergedPrs = @{ nodes = @(
                    @{ number = 714; baseRefName = 'website'; body = 'Closes #703, fixes #704'; mergedAt = '2026-11-28T19:00:00Z' },
                    @{ number = 690; baseRefName = 'main'; body = 'Closes #705'; mergedAt = '2026-11-28T19:00:00Z' },
                    @{ number = 600; baseRefName = 'main'; body = 'Fixes #611'; mergedAt = '2026-11-28T17:00:00Z' }) }
            closedIssues = @{ nodes = @(
                    # #649 closed by hand while its fix #686 was still open: flagged.
                    (New-Closed 649 -Events @(@{ __typename = 'CrossReferencedEvent'; willCloseTarget = $true; source = @{ __typename = 'PullRequest'; number = 686; merged = $false } }, $byHand)),
                    # A measurement, closed by hand with no linked PR (#623): not flagged.
                    (New-Closed 623 -Events @($byHand)),
                    # Closed by a merged PR: fine.
                    (New-Closed 610 -Events @(@{ __typename = 'ClosedEvent'; closer = @{ __typename = 'PullRequest'; number = 590; merged = $true } })),
                    # Closed by hand, but a merged PR closes it with a keyword: fine.
                    (New-Closed 611 -Events @(@{ __typename = 'CrossReferencedEvent'; willCloseTarget = $true; source = @{ __typename = 'PullRequest'; number = 599; merged = $false } }, $byHand)),
                    # A duplicate, and a closure 10 days ago: not looked at.
                    (New-Closed 672 -Reason 'NOT_PLANNED' -Events @(@{ __typename = 'CrossReferencedEvent'; willCloseTarget = $true; source = @{ __typename = 'PullRequest'; number = 1; merged = $false } })),
                    (New-Closed 500 -At '2026-11-18T12:00:00Z' -Events @(@{ __typename = 'CrossReferencedEvent'; willCloseTarget = $true; source = @{ __typename = 'PullRequest'; number = 2; merged = $false } }))) }
        } }
} | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$states = @{ 703 = 'OPEN'; 704 = 'CLOSED'; 705 = 'OPEN' }
$issueRows = Get-IssueRows $issueData $now { param($n) $states[[int]$n] }
$flags = ($issueRows | ForEach-Object { "$($_.Issue):$($_.Flag)" }) -join ','
Check ($flags -eq '703:ISSUE-OPEN-AFTER-MERGE,649:ISSUE-CLOSED-WITHOUT-FIX') "the issue flags are #703 open after a website merge and #649 closed without its fix (got '$flags')"
Check (($issueRows | Where-Object { $_.Issue -eq 649 }).Detail -match '#686, meant to close it, isn''t merged') '#649 names the unmerged PR'
Check (($issueRows | Where-Object { $_.Issue -eq 703 }).Detail -match '#714 merged into website') '#703 names the website merge'

# Rule 118 (#946): a cleared, green android/ PR with no QA pass on its head for over 20 minutes stalls.
$stallNow = [datetime]'2026-11-29T12:30:00Z'
function Stall-Pr([int] $N, [string] $ClearedAt, [string] $GreenAt, [bool] $Qa = $false) {
    New-Pr $N -Files @('android/app/src/main/x.kt') -Cleared $true -ClearedAt $ClearedAt -QaPassed $Qa -Checks @(
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/2'; completedAt = $GreenAt })
}
$stallData = @{ data = @{ repository = @{ pullRequests = @{ nodes = @(
                    (Stall-Pr 960 '2026-11-29T12:05:00Z' '2026-11-29T12:00:00Z'),        # 25 min since clearance: stalled
                    (Stall-Pr 961 '2026-11-29T12:20:00Z' '2026-11-29T12:10:00Z'),        # 10 min: not yet
                    (Stall-Pr 962 '2026-11-29T12:00:00Z' '2026-11-29T12:00:00Z' $true),  # QA passed: not stalled
                    (Stall-Pr 963 '2026-11-29T12:00:00Z' '2026-11-29T12:25:00Z')         # green only 5 min ago: not yet
                ) } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$stallRows = Get-SweepRows $stallData $stallNow { param($pr) if ($pr.clearedAt) { [datetime]$pr.clearedAt } else { [bool]$pr.clearedAtHead } } { param($pr) [bool]$pr.qaPassedAtHead }
function StallRow([int] $N) { $stallRows | Where-Object { $_.PR -eq $N } }
Check ((StallRow 960).Flags -match 'QA-STALL \(25 min\)') "25 min since clearance with no QA status is flagged (got '$((StallRow 960).Flags)')"
Check ((StallRow 961).Flags -notmatch 'QA-STALL') '10 min is not flagged'
Check ((StallRow 962).Flags -notmatch 'QA-STALL' -and (StallRow 962).Waiting -ne 'QA') "QA's status on the head stops it (and the PR isn't waiting on QA)"
Check ((StallRow 963).Flags -notmatch 'QA-STALL') 'the later of clearance and green starts the count'
# The label alone isn't QA's pass (#762): with qa-light but no status, it still waits on QA.
$labelOnly = @{ data = @{ repository = @{ pullRequests = @{ nodes = @(
                    (New-Pr 964 -Files @('android/app/src/main/x.kt') -Labels @('fleet', 'qa-light') -Cleared $true)) } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$labelRows = Get-SweepRows $labelOnly $stallNow { param($pr) [bool]$pr.clearedAtHead } { param($pr) [bool]$pr.qaPassedAtHead }
Check (($labelRows | Where-Object { $_.PR -eq 964 }).Waiting -eq 'QA') "a QA label without QA's status doesn't count as passed"

# The board holds more than one page (181 items on 29 Nov): the later pages are read too, so an item on
# page 2 isn't a BOARD-GAP.
function Board-Item([int] $N, [string] $Seat, [string] $Status) {
    $vals = @()
    if ($Seat) { $vals += @{ name = $Seat; field = @{ name = 'Seat' } } }
    if ($Status) { $vals += @{ name = $Status; field = @{ name = 'Status' } } }
    @{ content = @{ __typename = 'Issue'; number = $N; state = 'OPEN' }; fieldValues = @{ nodes = $vals } }
}
$pagedData = @{ data = @{
        repository = @{ pullRequests = @{ nodes = @(
                    @{ number = 990; isDraft = $false; body = 'Closes #926'; labels = @{ nodes = @(@{ name = 'fleet' }) }; files = @{ nodes = @() } }) }
            readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }
        organization = @{ projectV2 = @{ items = @{
                    pageInfo = @{ hasNextPage = $true; endCursor = 'c1' }
                    nodes = @((Board-Item 100 'dev1' 'In progress')) } } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$pages = @{
    c1 = (@{ pageInfo = @{ hasNextPage = $true; endCursor = 'c2' }; nodes = @((Board-Item 926 'dev2' 'In progress')) } | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
    c2 = (@{ pageInfo = @{ hasNextPage = $false; endCursor = $null }; nodes = @((Board-Item 906 'dev3' 'Ready')) } | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
}
$asked = [System.Collections.Generic.List[string]]::new()
Merge-BoardPages $pagedData { param($After) $asked.Add($After); $pages[$After] }
Check ((@($pagedData.data.organization.projectV2.items.nodes) | ForEach-Object { $_.content.number }) -join ',' -eq '100,926,906') 'every board page is read, in order'
Check (($asked -join ',') -eq 'c1,c2') "each page is asked for by the previous page's cursor (got '$($asked -join ',')')"
$pagedGaps = Get-BoardGaps $pagedData
Check (-not ($pagedGaps | Where-Object { $_.Issue -eq 926 })) "an issue on the board's second page isn't a BOARD-GAP"
$stopData = @{ data = @{ organization = @{ projectV2 = @{ items = @{ pageInfo = @{ hasNextPage = $true; endCursor = 'x' }; nodes = @((Board-Item 1 '' '')) } } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
Merge-BoardPages $stopData { param($After) $null }
Check (@($stopData.data.organization.projectV2.items.nodes).Count -eq 1) 'a page that can''t be read stops the paging, keeping what was read'
Check ($stopData.boardPartial -and -not $pagedData.boardPartial) 'and marks the board as read in part; a full read has no mark (#3257)'

# #968: the CI column uses the newest ci-ok run, not whichever the API lists last.
$ciRunsData = @{ data = @{ repository = @{ pullRequests = @{ nodes = @(
                    (New-Pr 980 -Checks @(
                        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/2'; startedAt = '2026-11-29T14:07:06Z'; completedAt = '2026-11-29T14:23:51Z' },
                        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/3'; startedAt = '2026-11-29T14:07:05Z'; completedAt = '2026-11-29T14:07:06Z' })),
                    (New-Pr 981 -Checks @(
                        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/3'; startedAt = '2026-11-29T14:00:00Z'; completedAt = '2026-11-29T14:05:00Z' },
                        @{ name = 'ci-ok'; status = 'IN_PROGRESS'; conclusion = $null; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/4'; startedAt = '2026-11-29T14:20:00Z'; completedAt = '0001-01-01T00:00:00Z' }))
                ) } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$ciRows = Get-SweepRows $ciRunsData ([datetime]'2026-11-29T14:30:00Z') { param($pr) [bool]$pr.clearedAtHead }
Check ((($ciRows | Where-Object { $_.PR -eq 980 }).CI) -eq 'green') "an older failure, then a newer success, is green (got '$(($ciRows | Where-Object { $_.PR -eq 980 }).CI)')"
Check ((($ciRows | Where-Object { $_.PR -eq 981 }).CI) -eq 'running') "a newer run still going is running, not the older failure (got '$(($ciRows | Where-Object { $_.PR -eq 981 }).CI)')"
# The shared helper itself.
$n = Select-NewestRun @(@{ conclusion = 'SUCCESS' }, @{ conclusion = 'FAILURE' })
Check ("$($n.conclusion)" -eq 'FAILURE') 'with no times, a tie goes to the run that is not a success'
$n = Select-NewestRun @(
    @{ status = 'IN_PROGRESS'; conclusion = $null; startedAt = '2026-11-29T14:10:00Z'; completedAt = '0001-01-01T00:00:00Z' },
    @{ status = 'COMPLETED'; conclusion = 'SUCCESS'; startedAt = '2026-11-29T13:50:00Z'; completedAt = '2026-11-29T14:30:00Z' })
Check ("$($n.status)" -eq 'IN_PROGRESS') 'a run still going wins over an older success that finished after it started'

# ConvertFrom-JsonList: a gh JSON array becomes separate items, and empty output an empty list.
$jl = ConvertFrom-JsonList '[{"number":1},{"number":2}]'
Check ($jl.Count -eq 2 -and $jl[1].number -eq 2) "ConvertFrom-JsonList splits gh's array into items (got $($jl.Count))"
Check ((ConvertFrom-JsonList '').Count -eq 0) 'ConvertFrom-JsonList gives an empty list for empty output'

# #1070: pr-sweep -Report prints the owner report from a fixture (owner-report.test.ps1 covers each figure).
$repFixture = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-report-$PID.json"
function Write-ReportFixture($Merged, $EscapeComments = @()) {
    @{ data = @{ repository = @{ pullRequests = @{ nodes = @() } } }
        report = @{
            comments = @(@{ user = @{ login = 'fleet-account' }; created_at = '2026-11-29T14:41:00Z'
                    body = "**Mailcrane progress, x**`n<!-- report-data: {""edition"":""hourly"",""to"":""2026-11-29T14:40:00Z"",""merged"":5,""bugsOpen"":9,""serious"":[],""fleetDone"":1,""youDone"":0,""needs"":[""917:Add the release signing key""]} -->" })
            merged = @($Merged)
            runs = @(@{ status = 'completed'; conclusion = 'success'; createdAt = '2026-11-29T15:00:00Z' }, @{ status = 'completed'; conclusion = 'cancelled'; createdAt = '2026-11-29T15:05:00Z' },
                @{ status = 'completed'; conclusion = 'failure'; createdAt = '2026-11-29T14:35:00Z'; updatedAt = '2026-11-29T14:50:00Z' })
            checklist = "- [ ] #975 attachments`n- [ ] **Add the release signing key** (#70)"
            issueStates = @{ '975' = @{ state = 'CLOSED'; createdAt = '2026-11-28T10:00:00Z' }; '70' = @{ state = 'OPEN'; createdAt = '2026-11-24T09:00:00Z' } }
            bugs = @(@{ number = 1; title = 'open bug'; state = 'OPEN'; createdAt = '2026-11-20T00:00:00Z'; labels = @(@{ name = 'bug' }) })
            dataLoss = @(); needsHuman = @(); escapeComments = @($EscapeComments)
        } } | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $repFixture -Encoding utf8
}
$env:MERGE_FLEET_ACCOUNT = 'fleet-account'
# The real machine's force log must not leak into the report (#2291).
$escLog = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-force-$PID.log"
$env:MAILCRANE_PREPUSH_FORCE_LOG = $escLog
# Nor the start-fleet force log (#2300).
$startLog = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-start-force-$PID.log"
$env:MAILCRANE_START_FORCE_LOG = $startLog
try {
    Write-ReportFixture @(@{ number = 978; title = 'feat(core): remote images for trusted senders (#555 part A)'; createdAt = '2026-11-29T14:00:00Z'; mergedAt = '2026-11-29T15:10:00Z'; labels = @(@{ name = 'fleet' }) })
    $repOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z'
    $repCode = $LASTEXITCODE
    $repText = $repOut -join "`n"
    Check ($repCode -eq 0 -and "$(@($repOut)[0])" -eq '**Mailcrane progress, 29 Nov, 15:40 UTC (hourly edition)**') "-Report prints the owner report from a fixture (exit $repCode, first line '$(@($repOut)[0])')"
    Check ($repText -match '14:40-15:40 UTC' -and $repText -match 'Changes merged: \*\*1\*\*' -and $repText -match '#978 Remote images for trusted senders') "-Report's window starts at the previous report's end, and lists the merge in plain words"
    Check ($repText -match 'fleet 1 of 1 done' -and $repText -match 'stale ticks on #917: #975' -and $repText -match 'Add the release signing key\*\* \(#70\)\. Waiting since 24 Nov') "-Report reads #917 with the closed issue and the maintainer's open item"
    Check ($repText -notmatch 'Helpers:' -and $repText -notmatch 'Computer:') "-Report with -NoBoard and no disk reading leaves helpers and disk out"
    Check ($repText -match 'Test runs passed: \*\*50%\*\*' -and $repText -match '1 cancelled of 3') "-Report counts a run by when it finished: one started before the window and finished in it counts"
    # #2291: the escape-hatches line shows only when a hatch was used today (UTC): qa-pass -Force verdicts by the
    # fleet account, and lines in the prepush force log.
    Check ($repText -notmatch 'escape hatches') '-Report prints no escape-hatches line when none was used'
    $forcedVerdict = '**mailbot.lead:** #7 aaaaaaa: QA light at aaaaaaa (recorded with -Force before review cleared this head, asked by mailbot.lead, ref #123, rule 113)'
    $mergedOne = @(@{ number = 978; title = 'feat(core): remote images for trusted senders (#555 part A)'; createdAt = '2026-11-29T14:00:00Z'; mergedAt = '2026-11-29T15:10:00Z'; labels = @(@{ name = 'fleet' }) })
    Write-ReportFixture $mergedOne @(@{ createdAt = '2026-11-29T10:00:00Z'; body = $forcedVerdict; author = @{ login = 'fleet-account' } },
        @{ createdAt = '2026-11-29T11:00:00Z'; body = $forcedVerdict; author = @{ login = 'outsider' } },
        @{ createdAt = '2026-11-28T11:00:00Z'; body = $forcedVerdict; author = @{ login = 'fleet-account' } })
    $escOut = (& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z') -join "`n"
    Check ($escOut -match '- escape hatches: 1 qa-pass -Force, 0 prepush force today') "-Report counts today's qa-pass -Force verdicts of the fleet account only (got: $(($escOut -split "`n" | Where-Object { $_ -match 'escape' }) -join ' | '))"
    [IO.File]::WriteAllText($escLog, "2026-11-29T09:00:00Z mailbot.dev1 b1 $('a' * 40)`r`n2026-11-29T10:00:00Z mailbot.dev2 b2 $('b' * 40)`r`n2026-11-28T10:00:00Z mailbot.dev1 b3 $('c' * 40)`r`n")
    $escOut = (& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z') -join "`n"
    Check ($escOut -match '- escape hatches: 1 qa-pass -Force, 2 prepush force today') "-Report adds today's prepush force log lines (got: $(($escOut -split "`n" | Where-Object { $_ -match 'escape' }) -join ' | '))"
    Write-ReportFixture $mergedOne
    $escOut = (& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z') -join "`n"
    Check ($escOut -match '- escape hatches: 0 qa-pass -Force, 2 prepush force today') '-Report shows the line for a forced prepush alone'
    # #2300: -AllowWorkflow records and start-fleet's force log join the same line.
    $wfRecord = '**mailbot.lead:** merged with -AllowWorkflow, asked by mailbot.lead, ref #2300 (a change to .github/workflows/website.yml merged into website; the lead read it, #1145)'
    [IO.File]::WriteAllText($startLog, "2026-11-29T08:00:00Z dev1 3000`n2026-11-28T08:00:00Z dev1 3000`n")
    Write-ReportFixture $mergedOne @(@{ createdAt = '2026-11-29T10:00:00Z'; body = $wfRecord; author = @{ login = 'fleet-account' } },
        @{ createdAt = '2026-11-29T11:00:00Z'; body = $wfRecord; author = @{ login = 'outsider' } })
    $escOut = (& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z') -join "`n"
    Check ($escOut -match '- escape hatches: 0 qa-pass -Force, 2 prepush force, 1 merge -AllowWorkflow, 1 start-fleet -Force today') "-Report adds today's -AllowWorkflow record (fleet account only) and start-fleet force line (got: $(($escOut -split "`n" | Where-Object { $_ -match 'escape' }) -join ' | '))"
    Remove-Item -Force $startLog -ErrorAction SilentlyContinue
    Remove-Item -Force $escLog
    Write-ReportFixture $mergedOne
    $sinceOut = (& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -Edition daily -Since '2026-11-29T00:00:00Z' -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z') -join "`n"
    Check ($sinceOut -match '00:00-15:40 UTC') "-Since sets the window's start"

    # #1271: -ReportDir writes the Discord messages (each at most 2,000 characters) and the data comment on its own.
    $manyMerged = @(1..70 | ForEach-Object { @{ number = 3000 + $_; title = "fix(core): a long merged change title number $_ that takes up room in the report"; createdAt = '2026-11-29T14:00:00Z'; mergedAt = '2026-11-29T15:10:00Z'; labels = @(@{ name = 'fleet' }) } })
    Write-ReportFixture $manyMerged
    $repDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-report-dir-$PID"
    Remove-Item -Recurse -Force $repDir -ErrorAction SilentlyContinue
    $dirOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -ReportDir $repDir -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z'
    $dirCode = $LASTEXITCODE
    $discordPath = Join-Path $repDir 'owner-report-discord.txt'; $dataPath = Join-Path $repDir 'owner-report-data.txt'
    Check ($dirCode -eq 0 -and (Test-Path $discordPath) -and (Test-Path $dataPath)) "-ReportDir writes both files (exit $dirCode): $($dirOut -join ' ')"
    if ((Test-Path $discordPath) -and (Test-Path $dataPath)) {
        $discordText = [IO.File]::ReadAllText($discordPath, [Text.Encoding]::UTF8)
        $dataText = [IO.File]::ReadAllText($dataPath, [Text.Encoding]::UTF8)
        $msgs = @($discordText -split "`n<!-- next message -->`n")
        Check ($msgs.Count -ge 2) "a long report needs more than one Discord message (got $($msgs.Count))"
        Check (@($msgs | Where-Object { $_.Length -gt 2000 }).Count -eq 0) "every Discord message is at most 2,000 characters ($(@($msgs | ForEach-Object { $_.Length }) -join ', '))"
        Check ($discordText -notmatch 'report-data' -and $discordText -match 'Changes merged: \*\*70\*\*') 'the Discord text has the report and no data comment'
        Check ($dataText -match '^<!-- report-data: \{.*\} -->$' -and $dataText -notmatch "`n" -and $dataText -match '"merged":70') 'the data file holds only the report-data comment'
        Check (-not ($dirOut -join "`n").Contains('Changes merged')) '-ReportDir prints the file sizes, not the report'
        Check ($discordText -notmatch '<details|</details|<summary|<!-- LEAD' -and (@($msgs | Where-Object { $_ -match '<!--' }).Count -eq 0)) 'the Discord messages hold no HTML: no details, summary, comment or LEAD placeholder'
        Check ($discordText -match '\[LEAD: headline' -and $discordText -notmatch 'a long merged change title number 5 ') 'the placeholders are [LEAD: ...] fill-ins and the merged list is not in the Discord text'
        Check ((Test-Path (Join-Path $repDir 'owner-report-merged.txt')) -and ([IO.File]::ReadAllText((Join-Path $repDir 'owner-report-merged.txt')) -match '#3070 ')) 'the merged list is in its own file for the lead'
        # Each fill-in filled up to its stated budget keeps the message at most 2,000 characters.
        $filled = @($msgs | ForEach-Object { [regex]::Replace($_, '\[LEAD: [^\]]*?at most (\d+) characters\]', { param($m) 'x' * [int]$m.Groups[1].Value }) })
        Check (@($filled | Where-Object { $_.Length -gt 2000 }).Count -eq 0) "filled to their budgets, every message is at most 2,000 characters ($(@($filled | ForEach-Object { $_.Length }) -join ', '))"
    }
    # A relative -ReportDir lands under PowerShell's location, even when .NET's current directory is elsewhere.
    $relRoot = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-rel-$PID"
    $null = New-Item -ItemType Directory -Force -Path $relRoot
    $relOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -Command "Set-Location '$relRoot'; & '$(Join-Path $PSScriptRoot 'pr-sweep.ps1')' -Json '$repFixture' -Report -ReportDir 'out' -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z'; exit `$LASTEXITCODE"
    Check ($LASTEXITCODE -eq 0 -and (Test-Path (Join-Path $relRoot 'out/owner-report-discord.txt')) -and (Test-Path (Join-Path $relRoot 'out/owner-report-data.txt'))) "a relative -ReportDir is written under PowerShell's location ($($relOut -join ' '))"
    # Nothing new (exit 3): the folder's old files are removed.
    Write-ReportFixture @()
    $null = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -Command "Set-Location '$relRoot'; & '$(Join-Path $PSScriptRoot 'pr-sweep.ps1')' -Json '$repFixture' -Report -ReportDir 'out' -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z'; exit `$LASTEXITCODE"
    Check ($LASTEXITCODE -eq 3 -and -not (Test-Path (Join-Path $relRoot 'out/owner-report-discord.txt')) -and -not (Test-Path (Join-Path $relRoot 'out/owner-report-data.txt'))) 'on exit 3 the last run''s files are removed'
    Remove-Item -Recurse -Force $relRoot, $repDir -ErrorAction SilentlyContinue

    Write-ReportFixture @()
    $emptyOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z'
    $emptyCode = $LASTEXITCODE
    Check ($emptyCode -eq 3 -and ($emptyOut -join "`n") -match 'nothing new since 14:40') "-Report exits 3 for an hour with nothing new (exit $emptyCode): $($emptyOut -join ' ')"
    $dailyOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -Edition daily -NoBoard -NoBus -NoDisk -Now '2026-11-29T07:00:00Z'
    Check ($LASTEXITCODE -eq 0 -and "$(@($dailyOut)[0])" -match '\(daily edition\)') "the daily edition is always printed, even with nothing new"
    Check (($dailyOut -join "`n") -match '28 Nov 07:00 to 29 Nov 07:00 UTC') "the daily window is the 24 hours to the latest 07:00"
    # #2687: a daily report before 07:00 UTC refuses (exit 2, nothing written); at 07:00, hourly, -Since and -AllowEarly run.
    $psExe = (Get-Process -Id $PID).Path
    $earlyDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-early-$PID"
    New-Item -ItemType Directory -Force -Path $earlyDir | Out-Null
    foreach ($f in 'owner-report-discord.txt', 'owner-report-data.txt', 'owner-report-merged.txt') { Set-Content -LiteralPath (Join-Path $earlyDir $f) -Value 'yesterday' }
    $earlyBase = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot 'pr-sweep.ps1'), '-Json', $repFixture, '-Report', '-NoBoard', '-NoBus', '-NoDisk')
    $earlyOut = (& $psExe @earlyBase -Edition daily -ReportDir $earlyDir -Now '2026-12-22T06:59:59Z') -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $earlyOut -match 'owner report: too early \(it is 06:59 UTC; a daily run before 07:00 would report the previous day\)\. Wait until 07:00 UTC and run again\.' -and $earlyOut -notmatch 'or pass -AllowEarly' -and @(Get-ChildItem $earlyDir).Count -eq 0) "#2687: a daily report at 06:59:59Z refuses with exit 2, removes yesterday's files and writes nothing (exit $LASTEXITCODE): $earlyOut"
    $offsetOut = (& $psExe @earlyBase -Edition daily -Now '2026-12-22T08:30:00+02:00') -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $offsetOut -match 'it is 06:30 UTC') "#2687: a -Now with an offset is judged in UTC (exit $LASTEXITCODE): $offsetOut"
    $sevenOut = (& $psExe @earlyBase -Edition daily -Now '2026-12-22T07:00:00Z') -join "`n"
    Check ($LASTEXITCODE -eq 0 -and $sevenOut -match '21 Dec 07:00 to 22 Dec 07:00 UTC') "#2687: exactly 07:00 runs (exit $LASTEXITCODE)"
    $allowOut = (& $psExe @earlyBase -Edition daily -AllowEarly -Now '2026-12-22T06:59:59Z') -join "`n"
    Check ($LASTEXITCODE -eq 0 -and $allowOut -match '20 Dec 07:00 to 21 Dec 07:00 UTC') "#2687: -AllowEarly runs and reports the previous day's window (exit $LASTEXITCODE)"
    $hourlyOut = (& $psExe @earlyBase -Edition hourly -Now '2026-12-22T03:00:00Z') -join "`n"
    Check ($LASTEXITCODE -in 0, 3 -and $hourlyOut -notmatch 'too early') "#2687: the hourly edition runs at 03:00 (exit $LASTEXITCODE)"
    $sinceEarly = (& $psExe @earlyBase -Edition daily -Since '2026-12-20T00:00:00Z' -Now '2026-12-22T03:00:00Z') -join "`n"
    Check ($LASTEXITCODE -eq 0 -and $sinceEarly -notmatch 'too early') "#2687: -Since with the daily edition runs at 03:00 (exit $LASTEXITCODE)"
    $bothOut = (& $psExe @earlyBase -Edition daily -Since '2026-12-20T00:00:00Z' -AllowEarly -Now '2026-12-22T03:00:00Z') -join "`n"
    Check ($LASTEXITCODE -eq 0 -and $bothOut -notmatch 'too early') "#2687: -Since with -AllowEarly runs (exit $LASTEXITCODE)"
    Remove-Item -Recurse -Force -LiteralPath $earlyDir -ErrorAction SilentlyContinue
    $badSince = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -Since 'yesterday-ish' -NoBoard -NoBus -NoDisk -Now '2026-11-29T15:40:00Z'
    Check ($LASTEXITCODE -eq 2 -and ($badSince -join ' ') -match "isn't a date") "an unreadable -Since stops with exit 2 instead of being dropped"

    # #1525: -Report runs the same disk check as a table sweep, after the report. disk-watch.ps1 gets fakes for its dry run and
    # for heavy.ps1, so no real sweep starts, and -DiskStateFile keeps its state out of the real .worktrees.
    $dwDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-diskwatch-$PID"
    New-Item -ItemType Directory -Force -Path $dwDir | Out-Null
    $dwHeavyLog = Join-Path $dwDir 'heavy.log'
    Set-Content -LiteralPath (Join-Path $dwDir 'disk-sweep.ps1') -Encoding utf8 -Value "param([switch] `$Apply)`n'  total                       12.3 GB'"
    Set-Content -LiteralPath (Join-Path $dwDir 'heavy.ps1') -Encoding utf8 -Value "Add-Content -LiteralPath '$dwHeavyLog' -Value (`$args -join ' ')`nStart-Sleep -Seconds 8`nexit 0"
    $env:DISK_WATCH_SWEEP = Join-Path $dwDir 'disk-sweep.ps1'
    $env:DISK_WATCH_HEAVY = Join-Path $dwDir 'heavy.ps1'
    $runReport = {
        param([string[]] $More)
        $o = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -NoBus -Now '2026-11-29T15:40:00Z' @More
        [pscustomobject]@{ Code = $LASTEXITCODE; Lines = @($o | ForEach-Object { "$_" }); Text = (@($o | ForEach-Object { "$_" }) -join "`n") }
    }
    Write-ReportFixture @(@{ number = 978; title = 'feat(core): remote images for trusted senders (#555 part A)'; createdAt = '2026-11-29T14:00:00Z'; mergedAt = '2026-11-29T15:10:00Z'; labels = @(@{ name = 'fleet' }) })
    $r = & $runReport @('-DiskFreeGB', '45', '-DiskStateFile', (Join-Path $dwDir 's45.json'))
    Check ($r.Code -eq 0 -and $r.Lines[0] -eq '**Mailcrane progress, 29 Nov, 15:40 UTC (hourly edition)**') "-Report -DiskFreeGB 45: the report still starts the output, exit 0 (exit $($r.Code)): $($r.Text)"
    $iDisk = [array]::FindIndex([string[]]$r.Lines, [Predicate[string]]{ param($l) $l -match 'DISK LOW: 45\.0 GB free' })
    $iBody = [array]::FindIndex([string[]]$r.Lines, [Predicate[string]]{ param($l) $l -match 'Changes merged' })
    Check ($iDisk -ge 0 -and $iBody -ge 0 -and $iDisk -gt $iBody) "-Report -DiskFreeGB 45: a DISK LOW row after the report body (disk at $iDisk, body at $iBody): $($r.Text)"
    $r = & $runReport @('-DiskFreeGB', '60', '-DiskStateFile', (Join-Path $dwDir 's60.json'))
    Check ($r.Code -eq 0 -and $r.Text -notmatch 'DISK' -and $r.Text -notmatch 'disk watch skipped') "-Report -DiskFreeGB 60: no DISK row, nothing about skipping (exit $($r.Code)): $($r.Text)"
    $r = & $runReport @('-NoDisk')
    Check ($r.Code -eq 0 -and $r.Lines[-1] -eq 'disk watch skipped (-NoDisk)' -and $r.Lines[-2] -eq 'bus watch skipped (-NoBus)') "-Report -NoDisk: the last line says the disk watch was skipped (-NoDisk): $($r.Text)"
    $r = & $runReport @()
    $wantSkip = if ($env:GITHUB_ACTIONS) { 'CI' } else { '-Json' }   # the script names CI first
    Check ($r.Code -eq 0 -and $r.Lines[-1] -eq "disk watch skipped ($wantSkip)") "-Report with a -Json fixture and no -DiskFreeGB: skipped ($wantSkip): $($r.Text)"
    $r = & $runReport @('-DiskFreeGB', '25', '-DiskStateFile', (Join-Path $dwDir 's25.json'))
    Check ($r.Text -match 'DISK LOW: 25\.0 GB free' -and $r.Text -match 'disk-sweep -Apply was started through heavy\.ps1') "-Report -DiskFreeGB 25: DISK LOW and the sweep start line: $($r.Text)"
    for ($i = 0; $i -lt 240 -and -not (Test-Path -LiteralPath $dwHeavyLog); $i++) { Start-Sleep -Milliseconds 250 }
    Check (Test-Path -LiteralPath $dwHeavyLog) '-Report -DiskFreeGB 25: the fake heavy.ps1 was started (it stays alive 8 s, so the sweep is still pending for the second run)'
    $r = & $runReport @('-DiskFreeGB', '25', '-DiskStateFile', (Join-Path $dwDir 's25.json'))
    Check ($r.Text -match 'DISK LOW' -and $r.Text -notmatch 'was started through heavy') "-Report, a second run within the hour: the state file stops a second sweep: $($r.Text)"
    # The disk check runs on an hour with nothing new too (exit 3), and beside -ReportDir's files.
    Write-ReportFixture @()
    $r = & $runReport @('-DiskFreeGB', '45', '-DiskStateFile', (Join-Path $dwDir 's45b.json'))
    Check ($r.Code -eq 3 -and $r.Text -match 'nothing new' -and $r.Text -match 'DISK LOW: 45\.0 GB free') "-Report with nothing new: exit 3 and the DISK LOW row still shown (exit $($r.Code)): $($r.Text)"
    Write-ReportFixture @(@{ number = 978; title = 'feat(core): remote images for trusted senders (#555 part A)'; createdAt = '2026-11-29T14:00:00Z'; mergedAt = '2026-11-29T15:10:00Z'; labels = @(@{ name = 'fleet' }) })
    $r = & $runReport @('-DiskFreeGB', '45', '-DiskStateFile', (Join-Path $dwDir 's45c.json'), '-ReportDir', (Join-Path $dwDir 'out'))
    Check ($r.Code -eq 0 -and $r.Text -match 'owner report written' -and $r.Text -match 'DISK LOW: 45\.0 GB free') "-Report -ReportDir: the disk row is printed beside the file sizes (exit $($r.Code)): $($r.Text)"
} finally {
    Remove-Item Env:MERGE_FLEET_ACCOUNT, Env:MAILCRANE_PREPUSH_FORCE_LOG, Env:MAILCRANE_START_FORCE_LOG, $escLog, $startLog, Env:DISK_WATCH_SWEEP, Env:DISK_WATCH_HEAVY, $repFixture -ErrorAction SilentlyContinue
    if ($dwDir) { Start-Sleep -Seconds 1; Remove-Item -Recurse -Force -LiteralPath $dwDir -ErrorAction SilentlyContinue }
}

# #1015: the fleet board's items join the app board's, every page; no fleet board, nothing added.
$twoBoards = @{ data = @{ organization = @{
            fleetBoards = @{ nodes = @(@{ number = 1; title = 'Mailcrane'; closed = $false }, @{ number = 7; title = 'Mailcrane fleet'; closed = $false }) }
            projectV2 = @{ items = @{ pageInfo = @{ hasNextPage = $false }; nodes = @((Board-Item 100 'dev1' 'In progress')) } } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$fleetPages = @{
    '' = (@{ pageInfo = @{ hasNextPage = $true; endCursor = 'f1' }; nodes = @((Board-Item 960 'docs' 'In review')) } | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
    'f1' = (@{ pageInfo = @{ hasNextPage = $false; endCursor = $null }; nodes = @((Board-Item 961 'dev3' 'In progress')) } | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
}
$fleetAsked = [System.Collections.Generic.List[string]]::new()
Add-FleetBoardItems $twoBoards { param($Number, $After) $fleetAsked.Add("$Number/$After"); $fleetPages["$After"] }
Check ((@($twoBoards.data.organization.projectV2.items.nodes) | ForEach-Object { $_.content.number }) -join ',' -eq '100,960,961') 'the fleet board''s items, every page, join the app board''s'
Check (($fleetAsked -join ',') -eq '7/,7/f1') "the fleet board is found by title and paged by cursor (got '$($fleetAsked -join ',')')"
$oneBoard = @{ data = @{ organization = @{ fleetBoards = @{ nodes = @(@{ number = 1; title = 'Mailcrane'; closed = $false }) }
            projectV2 = @{ items = @{ nodes = @((Board-Item 100 'dev1' 'In progress')) } } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
Check (-not $twoBoards.boardPartial) 'a full read of the fleet board has no mark'
Add-FleetBoardItems $twoBoards { param($Number, $After) $null }
Check ($twoBoards.boardPartial) 'a fleet board that can''t be read marks the board as read in part (#3257)'
Add-FleetBoardItems $oneBoard { param($Number, $After) throw 'not called' }
Check (@($oneBoard.data.organization.projectV2.items.nodes).Count -eq 1) 'no fleet board: nothing added'

# #992: MIGRATION CLASH. Main has 0031 and 0032.
$mig = 'core/crates/mailcrane-store/migrations/'
function Migration-Data([object[]] $Prs) {
    @{ data = @{ repository = @{
                mainMigrations = @{ entries = @(@{ name = '0031_colour_flag_ops.sql' }, @{ name = '0032_local_colour_flags.sql' }, @{ name = 'README.md' }) }
                pullRequests = @{ nodes = $Prs } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
}
function Mig-Pr([int] $N, [object[]] $Files) { @{ number = $N; files = @{ nodes = $Files } } }
$both = Get-MigrationClashes (Migration-Data @(
        (Mig-Pr 950 @(@{ path = "${mig}0033_priority.sql"; changeType = 'ADDED' }, @{ path = 'core/src/lib.rs'; changeType = 'MODIFIED' })),
        (Mig-Pr 978 @(@{ path = "${mig}0033_trusted_senders.sql"; changeType = 'ADDED' }))))
Check ($both.Count -eq 1 -and $both[0].Number -eq '0033' -and $both[0].PRs -eq '#950, #978') "two PRs adding 0033 are one clash naming both (got $(@($both | ForEach-Object { "$($_.Number) $($_.PRs)" }) -join '; '))"
Check ($both[0].Detail -match '0033_trusted_senders\.sql in #978: also added by #950, the older PR, which keeps it\. Renumber it to 0034') "the newer PR takes the next free number (got '$($both[0].Detail)')"
$gap = Get-MigrationClashes (Migration-Data @((Mig-Pr 981 @(@{ path = "${mig}0034_x.sql"; changeType = 'ADDED' }))))
Check ($gap.Count -eq 1 -and $gap[0].Number -eq '0034' -and $gap[0].Detail -match 'after a gap.*nothing open adds 0033.*Renumber it to 0033') "0034 after main's 0032 with no 0033 open is a gap, renumbered to 0033 (got $(@($gap | ForEach-Object { $_.Detail }) -join '; '))"
$clean = Get-MigrationClashes (Migration-Data @(
        (Mig-Pr 950 @(@{ path = "${mig}0033_priority.sql"; changeType = 'ADDED' })),
        (Mig-Pr 978 @(@{ path = "${mig}0034_trusted_senders.sql"; changeType = 'ADDED' }))))
Check ($clean.Count -eq 0) "a clean sequence (0033 then 0034 in two PRs) isn't flagged (got $($clean.Count))"
$old = Get-MigrationClashes (Migration-Data @((Mig-Pr 982 @(@{ path = "${mig}0032_again.sql"; changeType = 'ADDED' })), (Mig-Pr 984 @(@{ path = "${mig}0033_a.sql"; changeType = 'ADDED' }))))
Check ($old.Count -eq 1 -and $old[0].Detail -match 'already on main.*Renumber it to 0034') "a number on main is moved past the open PRs' numbers, not onto #984's 0033 (got '$($old[0].Detail)')"
$edit = Get-MigrationClashes (Migration-Data @(
        (Mig-Pr 983 @(@{ path = "${mig}0032_local_colour_flags.sql"; changeType = 'MODIFIED' })),
        (Mig-Pr 984 @(@{ path = "${mig}0033_a.sql"; changeType = 'ADDED' }))))
Check ($edit.Count -eq 0) 'editing an existing migration is not a clash'
$renamed = Get-MigrationClashes (Migration-Data @(
        (Mig-Pr 985 @(@{ path = "${mig}0033_moved.sql"; changeType = 'RENAMED' })),
        (Mig-Pr 986 @(@{ path = "${mig}0033_x.sql"; changeType = 'ADDED' }))))
Check ($renamed.Count -eq 1 -and $renamed[0].PRs -eq '#985, #986') 'a migration renamed to a new number counts'
$three = Get-MigrationClashes (Migration-Data @(
        (Mig-Pr 990 @(@{ path = "${mig}0033_a.sql" })), (Mig-Pr 991 @(@{ path = "${mig}0033_b.sql" })), (Mig-Pr 992 @(@{ path = "${mig}0034_c.sql" })), (Mig-Pr 993 @(@{ path = "${mig}0033_d.sql" }))))
Check ((@($three | ForEach-Object { "$($_.PRs)>$([regex]::Match($_.Detail, 'Renumber it to (\d+)').Groups[1].Value)" }) -join ' ') -eq '#990, #991>0035 #990, #993>0036') "three PRs on 0033 with 0034 taken: the others take 0035 and 0036 (got $(@($three | ForEach-Object { $_.Detail }) -join ' | '))"
$dupGap = Get-MigrationClashes (Migration-Data @((Mig-Pr 990 @(@{ path = "${mig}0035_a.sql" })), (Mig-Pr 991 @(@{ path = "${mig}0035_b.sql" }))))
Check ((@($dupGap | ForEach-Object { [regex]::Match($_.Detail, 'Renumber it to (\d+)').Groups[1].Value }) -join ',') -eq '0033,0034') "two PRs on 0035 past a gap: both move, to 0033 and 0034 (got $(@($dupGap | ForEach-Object { $_.Detail }) -join ' | '))"
$twice = Get-MigrationClashes (Migration-Data @((Mig-Pr 995 @(@{ path = "${mig}0033_a.sql" }, @{ path = "${mig}0033_b.sql" }))))
Check ($twice.Count -eq 1 -and $twice[0].Detail -match 'added twice in #995 \(0033_a\.sql keeps it\).*Renumber it to 0034') "one PR adding 0033 twice is flagged (got $(@($twice | ForEach-Object { $_.Detail }) -join ' | '))"
$noMain = @{ data = @{ repository = @{ mainMigrations = $null; pullRequests = @{ nodes = @((Mig-Pr 981 @(@{ path = "${mig}0033_x.sql" }))) } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
Check ((Get-MigrationClashes $noMain).Count -eq 0) "main's migrations unreadable: nothing is checked, not every PR flagged"
Check ((Get-MigrationClashes (Migration-Data @((Mig-Pr 1 @(@{ path = 'core/src/lib.rs' }))))).Count -eq 0) 'no migrations: no rows'

# #738: idle seats with their next item, and decisions waiting on the lead.
function Item([int] $N, [string] $Seat, [string] $Status) {
    $vals = @()
    if ($Seat) { $vals += @{ name = $Seat; field = @{ name = 'Seat' } } }
    if ($Status) { $vals += @{ name = $Status; field = @{ name = 'Status' } } }
    @{ content = @{ __typename = 'Issue'; number = $N; state = 'OPEN' }; fieldValues = @{ nodes = $vals } }
}
# An issue without a sev label would be unrated (#1844, never suggested), so $Sev adds one; '' leaves it unrated.
function Ready([int] $N, [string[]] $Labels, [string] $Body = '', [string] $Title = "issue $N", [bool] $Assigned = $false, [string] $Sev = 'sev:2', [string] $Created = '2026-11-01T00:00:00Z', $Milestone = $null) {
    if ($Sev) { $Labels = @($Labels) + $Sev }
    @{ number = $N; title = $Title; body = $Body; createdAt = $Created; milestone = $Milestone
        assignees = @{ nodes = @(if ($Assigned) { @{ login = 'someone' } }) }
        labels = @{ nodes = @($Labels | ForEach-Object { @{ name = $_ } }) } }
}
function Lead([int] $N, [string] $At) {
    @{ number = $N; title = "decision $N"; timelineItems = @{ nodes = @(@{ createdAt = $At; label = @{ name = 'needs-lead' } }) } }
}
$seatData = @{
    data = @{
        repository = @{
            pullRequests = @{ nodes = @(
                    @{ number = 620; isDraft = $false; body = 'Closes #602'; labels = @{ nodes = @(@{ name = 'fleet' }) }; files = @{ nodes = @(@{ path = 'docs/fleet.md' }) } },
                    @{ number = 621; isDraft = $true; body = 'Closes #555'; labels = @{ nodes = @(@{ name = 'fleet' }) }; files = @{ nodes = @() } },
                    @{ number = 622; isDraft = $false; body = 'Fixes #600'; labels = @{ nodes = @(@{ name = 'fleet' }) }; files = @{ nodes = @() } },
                    @{ number = 900; labels = @{ nodes = @() }; files = @{ nodes = @(@{ path = 'android/app/src/main/x/Other.kt' }) } }) }
            readyIssues = @{ nodes = @(
                    (Ready 100 @('agent-ready', 'area:ci') -Body 'Files: .github/workflows/ci.yml' -Assigned $true),  # dev1 lane, but claimed
                    (Ready 101 @('agent-ready', 'area:ci', 'blocked') -Body 'Files: .github/workflows/ci.yml'),        # dev1 lane, blocked
                    (Ready 102 @('agent-ready', 'area:ci') -Body 'Files: `android/app/build.gradle.kts`'),             # dev1's next
                    (Ready 103 @('agent-ready', 'area:docs') -Body 'Files: docs/fleet.md'),                            # the lead's lane, overlaps #620
                    (Ready 104 @('agent-ready', 'area:docs') -Body 'Files: website/index.html'),                       # the lead's next (a docs sub-agent)
                    (Ready 105 @('agent-ready', 'area:android') -Body 'Files: android/app/src/main/x/Other.kt'),       # #900 isn't a fleet PR: no overlap
                    (Ready 106 @('agent-ready', 'security') -Title 'OpenPGP 2/5: read' -Body 'decrypt'),               # dev1 lane (crypto)
                    (Ready 107 @('agent-ready', 'area:android', 'post-1.0')),                                           # never now
                    (Ready 108 @('agent-ready', 'area:android'))) }                                                     # on the board in progress
            leadIssues = @{ nodes = @((Lead 690 '2026-11-28T19:10:00Z'), (Lead 691 '2026-11-28T19:25:00Z')) }
            leadPrs = @{ nodes = @() }
        }
        organization = @{ projectV2 = @{ items = @{ nodes = @(
                        (Item 600 'dev3' 'In review'),     # dev3 (not a default seat) is busy
                        (Item 108 'dev3' 'In progress'),   # on dev3's board too
                        (Item 601 'qa' 'QA'),              # qa is busy
                        (Item 602 'dev2' ''),              # dev2's item has no Status, and a board gap
                        (Item 690 'dev2' 'Ready')) } } }
    }
} | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$seatRows = Get-SeatRows $seatData
function SeatRow([string] $S) { $seatRows | Where-Object { $_.Seat -eq $S } }
Check (-not (SeatRow 'qa')) 'a seat with an item in QA is not idle'
Check ((SeatRow 'dev1').Next -match '^#102 ') "idle dev1 gets the oldest free, unblocked issue in its lanes (got '$((SeatRow 'dev1').Next)')"
Check ((SeatRow 'lead').Next -match '^#104 ' -and (SeatRow 'lead').Why -match "lane 'fleet scripts and docs'; skipped #103 overlaps #620 \(docs/fleet.md\)") "the lead takes the docs lane and skips the issue that overlaps an open fleet PR, naming it (got '$((SeatRow 'lead').Why)')"
# #1844: seats pick by sev, then milestone, then age; sev 4-5 and unrated are never suggested. A sev:1 non-bug
# outranks an older sev:3 bug in the same lane.
$sevSeat = [pscustomobject]@{ data = [pscustomobject]@{ repository = [pscustomobject]@{
            pullRequests = [pscustomobject]@{ nodes = @() }
            readyIssues = [pscustomobject]@{ nodes = @(
                    (Ready 201 @('agent-ready', 'area:android', 'bug') -Sev 'sev:3' -Created '2026-10-01T00:00:00Z'),
                    (Ready 202 @('agent-ready', 'area:android') -Sev 'sev:5' -Created '2026-10-02T00:00:00Z'),
                    (Ready 203 @('agent-ready', 'area:android') -Sev '' -Created '2026-10-03T00:00:00Z'),
                    (Ready 204 @('agent-ready', 'area:android') -Sev 'sev:2' -Created '2026-11-05T00:00:00Z'),
                    (Ready 205 @('agent-ready', 'area:android') -Sev 'sev:1' -Created '2026-11-06T00:00:00Z' -Milestone @{ number = 9 }),
                    (Ready 206 @('agent-ready', 'area:android') -Sev 'sev:1' -Created '2026-11-07T00:00:00Z' -Milestone @{ number = 3 })) }
            }
        organization = [pscustomobject]@{ projectV2 = [pscustomobject]@{ items = [pscustomobject]@{ nodes = @() } } } } } |
    ConvertTo-Json -Depth 20 | ConvertFrom-Json
$sevSeatRows = Get-SeatRows $sevSeat
$sevSeatRow = $sevSeatRows | Where-Object { $_.Seat -eq 'dev1' }
Check ($sevSeatRow.Next -match '^#206 ' -and $sevSeatRow.Why -match 'sev:1') "sev: dev1's Next is the sev:1 issue with the lowest milestone, and Why names the sev (got '$($sevSeatRow.Next) / $($sevSeatRow.Why)')"
$sevSeat.data.repository.readyIssues.nodes = @($sevSeat.data.repository.readyIssues.nodes | Where-Object { $_.number -in 202, 203 })
$sevSeatRows = Get-SeatRows $sevSeat
Check (($sevSeatRows | Where-Object { $_.Seat -eq 'dev1' }).Next -eq '-') 'sev: a sev 4-5 or unrated issue is never a Next'

# #1234: only dev1, lead and qa are judged by default; dev2, dev3 and docs only while they run.
$seatNames = @($seatRows | ForEach-Object { $_.Seat })
Check (@($seatNames | Where-Object { $_ -notin 'dev1', 'lead', 'qa' }).Count -eq 0) "idle suggestions name only dev1, lead and qa (got '$($seatNames -join ',')')"
Check (@($seatRows | Where-Object { $_.Next -ne '-' } | ForEach-Object { $_.Seat } | Where-Object { $_ -notin 'dev1', 'lead' }).Count -eq 0) 'only dev1 and the lead get a next item'
$extraRows = Get-SeatRows $seatData @() ([datetime]::UtcNow) '' @('dev2', 'dev3')
$dev2Row = $extraRows | Where-Object { $_.Seat -eq 'dev2' }
Check ($dev2Row -and $dev2Row.Next -eq '-' -and $dev2Row.Why -match 'not a default seat') "a running dev2 is listed, with no suggestion (got '$($dev2Row.Next)', '$($dev2Row.Why)')"
Check (-not ($extraRows | Where-Object { $_.Seat -eq 'dev3' })) 'a running dev3 with an item in progress is not idle'
Check ((($extraRows | Where-Object { $_.Seat -eq 'dev1' }).Next) -match '^#102 ') 'a running dev2 takes nothing from dev1'
# Rule 114 (#929): idle means nothing on GitHub shows the seat at work, not only no board task.
$sigNow = [datetime]'2026-11-29T11:30:00Z'
$sigData = @{
    data = @{
        repository = @{ pullRequests = @{ nodes = @() }; readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }
        organization = @{ projectV2 = @{ items = @{ nodes = @(
                        (Item 924 'dev2' 'Ready'),       # dev2's PR: no In progress status (stale), but pushed 5 min ago
                        (Item 925 'dev1' 'Ready'),       # dev1's PR: last push 30 min ago, nothing waiting on dev1
                        (Item 926 'docs' 'Ready'),       # docs' PR: waits on its owner (CI red)
                        (Item 927 'dev3' 'Ready')) } } } # dev3's PR: held with wip, pushed long ago
    }
} | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$prRows = @(
    [pscustomobject]@{ PR = 924; Waiting = 'review'; PushedAt = $sigNow.AddMinutes(-5) },
    [pscustomobject]@{ PR = 925; Waiting = 'review'; PushedAt = $sigNow.AddMinutes(-30) },
    [pscustomobject]@{ PR = 926; Waiting = 'owner'; PushedAt = $sigNow.AddMinutes(-90) },
    [pscustomobject]@{ PR = 927; Waiting = 'owner (wip)'; PushedAt = $sigNow.AddHours(-5) },
    [pscustomobject]@{ PR = 928; Waiting = 'QA'; PushedAt = $sigNow.AddMinutes(-60) })
# dev2, dev3 and docs run as seats of their own here (#1234: judged only then).
$idle = Get-SeatRows $sigData $prRows $sigNow '' @('dev2', 'dev3', 'docs')
function IdleRow([string] $S) { $idle | Where-Object { $_.Seat -eq $S } }
Check (-not (IdleRow 'dev2')) 'a seat with a stale board status but a push 5 min ago is not idle'
Check ((IdleRow 'dev1') -and (IdleRow 'dev1').Evidence -match 'no push in 20 min \(last push #925 at 11:00\)') "a seat with no task and no push for 30 min is idle, with the evidence (got '$((IdleRow 'dev1').Evidence)')"
Check (-not (IdleRow 'docs')) 'a seat with a PR waiting on it is not idle'
Check ((IdleRow 'dev3') -and (IdleRow 'dev3').Evidence -match 'last push #927') 'a held wip PR alone does not make its seat busy'
Check (-not (IdleRow 'qa')) 'QA is busy while a PR waits for QA'
$busy = (Get-SeatSignals $sigData $prRows $sigNow).Busy
Check ((@($busy['dev2']) -join ',') -eq '#924 pushed 11:25' -and (@($busy['docs']) -join ',') -match '#926 waits on it \(owner\)') 'each busy seat gets its evidence'
Check ((@($busy['qa']) -join ',') -eq '#928 waits for QA') "QA's evidence names the PR"

# #929: a PR with no board Seat takes its seat from an Owner line the fleet account wrote and last
# edited (rule 96); a recent push on a PR nobody's seat claims is listed as unattributed.
$ownData = @{
    data = @{
        repository = @{ pullRequests = @{ nodes = @(
                    @{ number = 940; body = "Closes #1`nOwner: mailbot.dev2"; author = @{ login = 'fleet-bot' }; editor = $null },
                    @{ number = 941; body = "Owner: mailbot.dev1"; author = @{ login = 'fleet-bot' }; editor = @{ login = 'outsider' } },
                    @{ number = 942; body = "Owner: mailbot.dev3"; author = @{ login = 'outsider' }; editor = $null },
                    @{ number = 943; body = 'no owner line'; author = @{ login = 'fleet-bot' }; editor = $null }) }
            readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }
        organization = @{ projectV2 = @{ items = @{ nodes = @() } } }
    }
} | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$ownRows = @(940, 941, 942, 943 | ForEach-Object { [pscustomobject]@{ PR = $_; Waiting = 'review'; PushedAt = $sigNow.AddMinutes(-3) } })
$own = Get-SeatSignals $ownData $ownRows $sigNow 'fleet-bot'
Check ((@($own.Busy['dev2']) -join ',') -eq '#940 pushed 11:27') "the fleet's own Owner line gives the PR's seat"
Check (-not $own.Busy.ContainsKey('dev1')) 'an Owner line edited by someone else is ignored'
Check (-not $own.Busy.ContainsKey('dev3')) "an outsider's Owner line is ignored"
Check ((@($own.Unattributed) -join ',') -eq '941,942,943') "recent pushes nobody's seat claims are listed as unattributed (got '$(@($own.Unattributed) -join ',')')"
$ownIdle = Get-SeatRows $ownData $ownRows $sigNow 'fleet-bot'
Check ((@($ownIdle | Where-Object { $_.Seat -eq 'dev1' })).Evidence -match 'unattributed recent push: #941, #942, #943') 'an idle row warns about unattributed pushes'

$decisionRows = Get-DecisionRows $seatData $now
Check (($decisionRows | ForEach-Object { $_.Item }) -join ',' -eq '690,691') 'decisions are listed oldest first'
$d690 = $decisionRows | Where-Object { $_.Item -eq 690 }
Check ($d690.Age -eq 20 -and $d690.Flag -eq 'DECISION-STALE' -and $d690.Seat -eq 'dev2' -and $d690.Alert -match 'waited 20 min on #690') "a needs-lead label 20 min old is DECISION-STALE with its alert line (got $($d690.Age), '$($d690.Flag)')"
Check (-not ($decisionRows | Where-Object { $_.Item -eq 691 }).Flag) 'a 5-minute-old decision is not stale yet'
$gaps = Get-BoardGaps $seatData
$gapText = ($gaps | ForEach-Object { "$($_.Issue):$($_.Missing)" }) -join ','
Check ($gapText -eq '602:no Status,555:not on the board') "board gaps: #602 has a Seat but no Status, #555 isn't on the board; #600 is complete (got '$gapText')"
Check (($gaps | Where-Object { $_.Issue -eq 555 }).Fix -eq "scripts/fleet/project-sync.ps1 -Item 555 -Status 'In progress' -Seat <seat>") 'a draft PR suggests In progress'

# #830: with no fleet account (MERGE_FLEET_ACCOUNT empty, gh signed out) it stops instead of checking clearances.
$noUserDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-nouser-$PID"
New-Item -ItemType Directory -Force $noUserDir | Out-Null
$fakeGh = Join-Path $noUserDir 'gh.ps1'
Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value @'
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') { '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}'; exit 0 }
exit 1
'@
$env:PR_SWEEP_GH = $fakeGh
$savedAccount = $env:MERGE_FLEET_ACCOUNT
Remove-Item Env:\MERGE_FLEET_ACCOUNT, Env:\PR_SWEEP_LIB -ErrorAction SilentlyContinue
try {
    $sweepOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1')) -join "`n"
    $sweepCode = $LASTEXITCODE
    Check ($sweepCode -eq 2 -and $sweepOut -match "can't tell the fleet's account") "no fleet account: it stops (got $sweepCode): $sweepOut"
} finally {
    Remove-Item Env:\PR_SWEEP_GH -ErrorAction SilentlyContinue
    if ($savedAccount) { $env:MERGE_FLEET_ACCOUNT = $savedAccount }
    Remove-Item -Recurse -Force -LiteralPath $noUserDir -ErrorAction SilentlyContinue
}

# #852: on the fixture (-Json), the JSON rows are the text table's rows.
$fixtureFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-fixture-$PID.json"
$data | ConvertTo-Json -Depth 30 | Set-Content -LiteralPath $fixtureFile -Encoding utf8
Remove-Item Env:\PR_SWEEP_LIB -ErrorAction SilentlyContinue
try {
    $textOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $fixtureFile -Now '2026-11-28T12:00:00Z') -join "`n"
    $fixtureJson = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $fixtureFile -Now '2026-11-28T12:00:00Z' -Out json) -join "`n"
    $fx = $null
    try { $fx = $fixtureJson | ConvertFrom-Json } catch { }
    Check ($null -ne $fx -and @($fx.prs).Count -gt 0) "the fixture gives JSON rows: $fixtureJson"
    foreach ($r in @($fx.prs)) {
        $line = @($textOut -split "`n" | Where-Object { $_ -match "^\s*$($r.PR)\s" }) | Select-Object -First 1
        Check ([bool]$line) "PR $($r.PR) is in both outputs"
        if ($line -and $r.Flags) { Check ($line -match [regex]::Escape(($r.Flags -split '; ')[0])) "PR $($r.PR)'s first flag is the same in both" }
    }
    # #1210: the heavy slot's holder and age; held for over 15 minutes, HEAVY-STUCK with the pid and seat,
    # and the sweep fails. A live holder (this test's process) recorded 20 minutes ago, then none.
    $heavyLock = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-heavy-$PID.lock"
    $meStart = (Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
    [pscustomobject]@{
        pid = $PID; pidStart = $meStart; parentPid = $PID; parentStart = $meStart; seat = 'mailbot.qa'
        command = 'cargo xtask dev-mail'; sinceTicks = [DateTime]::UtcNow.AddMinutes(-20).Ticks
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $heavyLock
    $stuckOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $fixtureFile -Now '2026-11-28T12:00:00Z' -HeavyLockFile $heavyLock) -join "`n"
    $stuckCode = $LASTEXITCODE
    Check ($stuckCode -eq 1 -and $stuckOut -match "HEAVY-STUCK: pid $PID, seat mailbot\.qa, held 20 min" -and $stuckOut -match 'the heavy slot is stuck') "a 20-minute heavy hold is HEAVY-STUCK with pid and seat, and fails the sweep (exit $stuckCode)"
    Remove-Item -Force -LiteralPath $heavyLock -ErrorAction SilentlyContinue
    $freeOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $fixtureFile -Now '2026-11-28T12:00:00Z' -HeavyLockFile $heavyLock) -join "`n"
    Check ($freeOut -match 'heavy: the slot is free' -and $freeOut -notmatch 'HEAVY-STUCK|heavy slot is stuck') 'a free heavy slot is shown as free, unflagged'
    Check ($textOut -notmatch 'heavy:') 'without -HeavyLockFile a fixture sweep leaves the heavy check out'

    # #1673: STALLED WAIT. A seat whose status says it's waiting, while its newest heavy job's process is
    # gone, gets the row and fails the sweep; with the job's process alive (this test's), it doesn't.
    $jobDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-jobs-$PID"
    New-Item -ItemType Directory -Force $jobDir | Out-Null
    $jobLock = Join-Path $jobDir 'heavy.lock'
    $statusFile = Join-Path $jobDir 'statuses.json'
    '{"mailbot.dev1": "waiting for clippy retry result", "mailbot.qa": "exploratory pass"}' | Set-Content -Encoding utf8 -LiteralPath $statusFile
    function Write-JobRecord([string] $Seat, [int] $Id, [long] $Start, $Ended = $null) {
        [pscustomobject]@{ pid = $Id; pidStart = $Start; seat = $Seat; dir = 'C:\w\dev1'; command = 'cargo clippy -p mailcrane-store'
            target = $null; sinceTicks = $jobNow.AddMinutes(-30).Ticks; endedTicks = $Ended; exit = $null
        } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath "$jobLock.job-$Id.json"
    }
    $jobNow = [DateTime]::UtcNow
    $sweepArgs = @('-Json', $fixtureFile, '-Now', $jobNow.ToString('o'), '-HeavyLockFile', $jobLock, '-SeatStatusFile', $statusFile)
    # Dead: a process that has exited (pid 4, System, won't do: its start time can't be read, so it counts
    # as alive).
    $gone = Start-Process cmd.exe -ArgumentList '/c', 'exit' -WindowStyle Hidden -PassThru
    $gone.WaitForExit()
    $goneId = $gone.Id
    Write-JobRecord 'mailbot.dev1' $goneId 1
    $deadOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') @sweepArgs) -join "`n"
    $deadCode = $LASTEXITCODE
    Check ($deadCode -eq 1 -and $deadOut -match "STALLED WAIT: mailbot\.dev1 in C:\\w\\dev1: its heavy job \(pid $goneId, cargo clippy -p mailcrane-store\) started 30 min ago and died before it ended, and its status still says 'waiting for clippy retry result'" -and $deadOut -match '1 stalled wait') "a waiting seat whose job's process is gone is STALLED WAIT and fails the sweep (exit $deadCode):`n$deadOut"
    Remove-Item -Force -LiteralPath "$jobLock.job-$goneId.json"
    # Alive: this test's own process.
    Write-JobRecord 'mailbot.dev1' $PID $meStart
    $liveOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') @sweepArgs) -join "`n"
    Check ($liveOut -notmatch 'STALLED WAIT|stalled wait') "a waiting seat whose job is still running isn't flagged:`n$liveOut"
    Remove-Item -Force -LiteralPath "$jobLock.job-$PID.json"
    # A dead job of a seat whose status doesn't say it's waiting: no row.
    Write-JobRecord 'mailbot.qa' $goneId 1
    $busyOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') @sweepArgs) -join "`n"
    Check ($busyOut -notmatch 'STALLED WAIT') "a seat that isn't waiting isn't flagged for an old job:`n$busyOut"
    # A status file that can't be read is a check error that fails the sweep, not a crash.
    'not json {' | Set-Content -Encoding utf8 -LiteralPath $statusFile
    $badOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') @sweepArgs) -join "`n"
    $badCode = $LASTEXITCODE
    Check ($badCode -eq 1 -and $badOut -match 'STALLED WAIT CHECK ERROR: ' -and $badOut -match 'the stalled-wait check failed') "an unreadable status file is reported and fails the sweep (exit $badCode):`n$badOut"
    Remove-Item -Force -LiteralPath $jobDir -Recurse -ErrorAction SilentlyContinue

    # The rule itself: the newest job per seat and worktree counts; no statuses, only a recent job that
    # died before it ended.
    $at = [DateTime]::UtcNow
    $rec = { param($Seat, $Dir, $Id, $Min, $Ended) [pscustomobject]@{ seat = $Seat; dir = $Dir; pid = $Id; pidStart = 1; command = 'cargo clippy --workspace'
            sinceTicks = $at.AddMinutes(-$Min).Ticks; endedTicks = $Ended; exit = 0 } }
    $alive = { param($r) $r.pid -eq 1 }
    $statuses = @{ 'mailbot.dev1' = 'Waiting on the clippy job' }
    $older = & $rec 'mailbot.dev1' 'C:\a' 2 60 $null
    $newer = & $rec 'mailbot.dev1' 'C:\a' 1 10 $null
    Check ((Get-StalledWaits @($older, $newer) $statuses $at $alive).Count -eq 0) 'only the newest job of a seat and worktree counts'
    $other = & $rec 'mailbot.dev1' 'C:\b' 3 20 $null
    Check ((Get-StalledWaits @($older, $newer, $other) $statuses $at $alive).Count -eq 1) "a sub-agent's worktree is judged on its own"
    $ended = & $rec 'mailbot.dev1' 'C:\a' 5 20 5
    Check ((Get-StalledWaits @($ended) $statuses $at $alive).Count -eq 1) 'a waiting seat whose job ended is flagged too: the notice was missed'
    Check ((Get-StalledWaits @($ended) $null $at $alive).Count -eq 0) 'with no statuses, a job that ended is not flagged'
    Check ((Get-StalledWaits @($ended) @{ 'dev1' = 'waiting for CI on #1700' } $at $alive).Count -eq 0) "a status that waits on something else (CI after a prepush clippy) isn't flagged"
    Check ((Get-StalledWaits @($ended) @{ 'dev1' = 'waiting on my heavy job' } $at $alive).Count -eq 1) 'a status naming the heavy job counts, the seat given without mailbot.'
    Check ((Get-StalledWaits @($other) $null $at $alive).Count -eq 1) 'with no statuses, a job that died before it ended is flagged'
    $oldDeath = & $rec 'mailbot.dev1' 'C:\b' 3 400 $null
    Check ((Get-StalledWaits @($oldDeath) $null $at $alive).Count -eq 0) 'with no statuses, a death over 6 hours old is not flagged'
    $killed = & $rec 'mailbot.dev1' 'C:\b' 3 20 5
    $killed.exit = 'killed'
    Check ((Get-StalledWaits @($killed) $null $at $alive).Count -eq 1) 'with no statuses, a job killed from outside is flagged'
    # #1686: a seat restart stops its job ('stopped'): with no statuses that's no stall, but a seat that says it waits is judged as before.
    $stoppedJob = & $rec 'mailbot.dev1' 'C:\b' 3 20 5
    $stoppedJob.exit = 'stopped'
    Check ((Get-StalledWaits @($stoppedJob) $null $at $alive).Count -eq 0) 'with no statuses, a job stopped because its caller went away (a seat restart) is not flagged'
    Check ((Get-StalledWaits @($stoppedJob) @{ 'mailbot.dev1' = 'waiting for the clippy job' } $at $alive).Count -eq 1) 'a stopped job a seat is waiting on is still flagged'
    $killed.exit = 'cancelled'
    Check ((Get-StalledWaits @($killed) $null $at $alive).Count -eq 0) 'with no statuses, a job its seat cancelled is not flagged'
} finally {
    Remove-Item -Force -LiteralPath $fixtureFile -ErrorAction SilentlyContinue
}

# #951 (rule 120): ready to queue but outside the merge queue for over 10 minutes is UNQUEUED.
function Ready-Pr([int] $N, [string] $ClearedAt, [string] $GreenAt, [string[]] $Files = @('core/src/lib.rs'), [string] $QaAt = '', [bool] $Queued = $false, [string[]] $Labels = @('fleet')) {
    $p = New-Pr $N -Files $Files -Labels $Labels -Cleared $true -ClearedAt $ClearedAt -Checks @(
        @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/2'; completedAt = $GreenAt })
    if ($QaAt) { $p.qaPassedAt = $QaAt }
    if ($Queued) { $p.mergeQueueEntry = @{ state = 'QUEUED' } }
    $p
}
$unqData = @{ data = @{ repository = @{ pullRequests = @{ nodes = @(
                    (Ready-Pr 970 '2026-11-29T12:10:00Z' '2026-11-29T12:12:00Z'),                       # ready 18 min: UNQUEUED
                    (Ready-Pr 971 '2026-11-29T12:25:00Z' '2026-11-29T12:20:00Z'),                       # ready 5 min: not yet
                    (Ready-Pr 972 '2026-11-29T12:00:00Z' '2026-11-29T12:00:00Z' -Queued $true),         # in the queue: fine
                    (Ready-Pr 973 '2026-11-29T12:00:00Z' '2026-11-29T12:00:00Z' -Labels @('fleet', 'wip')), # held: not ready
                    (Ready-Pr 974 '2026-11-29T12:00:00Z' '2026-11-29T12:00:00Z' @('android/a.kt') '2026-11-29T12:24:00Z')  # QA passed 6 min ago
                ) } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$clearOf = { param($pr) if ($pr.clearedAt) { [datetime]$pr.clearedAt } else { [bool]$pr.clearedAtHead } }
$qaTimeOf = { param($pr) if ($pr.qaPassedAt) { [datetime]$pr.qaPassedAt } else { [bool]$pr.qaPassedAtHead } }
$unqRows = Get-SweepRows $unqData $stallNow $clearOf $qaTimeOf
function UnqRow([int] $N) { $unqRows | Where-Object { $_.PR -eq $N } }
Check ((UnqRow 970).Flags -match 'UNQUEUED \(18 min\)') "ready 18 min outside the queue is UNQUEUED (got '$((UnqRow 970).Flags)')"
Check ((UnqRow 971).Flags -notmatch 'UNQUEUED') 'ready 5 min is not yet'
Check ((UnqRow 972).Flags -notmatch 'UNQUEUED') 'a queued PR is not UNQUEUED'
Check ((UnqRow 973).Flags -notmatch 'UNQUEUED') 'a wip PR is not UNQUEUED'
Check ((UnqRow 974).Flags -notmatch 'UNQUEUED' -and (UnqRow 974).Waiting -eq 'lead') "an android PR counts from QA's pass, not its clearance (got '$((UnqRow 974).Flags)')"

# #951: seat-memory's state file from git's common directory (that path once lost its backslash).
Check ((Get-SeatStateFile 'C:/Users/x/mailcrane/.git') -eq 'C:\Users\x\mailcrane\.worktrees\seat-memory.json') "the state file sits in the main checkout's .worktrees (got '$(Get-SeatStateFile 'C:/Users/x/mailcrane/.git')')"
Check ((Get-SeatStateFile '') -eq '') 'no repository, no state file'

# #951 (rule 119): SEATS OFFLINE names an expected seat with no running process, with when it was last seen.
$offDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-offline-$PID"
New-Item -ItemType Directory -Force $offDir | Out-Null
$offFixture = Join-Path $offDir 'fixture.json'
@{ data = @{ repository = @{ pullRequests = @{ nodes = @() }; readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }
        organization = @{ projectV2 = @{ items = @{ nodes = @() } } } } } | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $offFixture -Encoding utf8
$offState = Join-Path $offDir 'state.json'
'{"spec":{"mb":300,"time":"2026-11-29T11:20:00Z"}}' | Set-Content -LiteralPath $offState -Encoding utf8
function Proc([int] $Id, [string] $Seat) { @{ ProcessId = $Id; ParentProcessId = 1; Name = 'claude.exe'; CommandLine = "claude -n mailbot.$Seat"; WorkingSetSize = 300MB } }
$noSpecProcs = Join-Path $offDir 'nospec.json'
@((Proc 1 'dev1'), (Proc 2 'docs')) | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $noSpecProcs -Encoding utf8
$allProcs = Join-Path $offDir 'all.json'
@((Proc 1 'dev1'), (Proc 2 'docs'), (Proc 3 'spec')) | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $allProcs -Encoding utf8
try {
    $off = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $noSpecProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec') -join "`n"
    Check ($off -match 'SEATS OFFLINE \(no running process; rule 119\): spec \(last seen 11:20 UTC 2026-11-29\)' -and $off -match 'start-fleet\.ps1 -Restart <seat> -Unattended' -and $off -match '1 seat\(s\) offline') "with spec's process absent, SEATS OFFLINE names it and says what to do:`n$off"
    $on = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $allProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec') -join "`n"
    Check ($on -notmatch 'SEATS OFFLINE' -and $on -match '0 seat\(s\) offline') "with every seat present there's no row:`n$on"
    $offJson = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $noSpecProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec' -Out json) -join "`n" | ConvertFrom-Json
    Check ((@($offJson.seatsOffline) | ForEach-Object { $_.Seat }) -join ',' -eq 'spec') '-Out json carries seatsOffline'

    # #1090: CONTEXT names a running seat whose last turn read over 300k tokens.
    $ctxRoot = Join-Path $offDir 'projects\x-mailcrane'
    New-Item -ItemType Directory -Force $ctxRoot | Out-Null
    [IO.File]::WriteAllLines((Join-Path $ctxRoot 'a.jsonl'), @('{"customTitle":"mailbot.dev1"}', '{"usage":{"input_tokens":3,"cache_creation_input_tokens":1,"cache_read_input_tokens":412000,"output_tokens":9}}'))
    [IO.File]::WriteAllLines((Join-Path $ctxRoot 'b.jsonl'), @('{"customTitle":"mailbot.docs"}', '{"usage":{"input_tokens":3,"cache_creation_input_tokens":1,"cache_read_input_tokens":90000,"output_tokens":9}}'))
    $big = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $allProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec' -SessionRoot (Join-Path $offDir 'projects')) -join "`n"
    Check ($big -match 'CONTEXT \(last turn over 300k tokens[^)]*\): dev1 \(412k\)\.' -and $big -notmatch 'docs \(\d+k\)') "a seat over 300k tokens of context gets a CONTEXT row, one under doesn't:`n$big"
    # A non-default -ContextTokens reaches the filter (the dot-sourced seat-memory.ps1 must not reset it to 300k).
    $low = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $allProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec' -SessionRoot (Join-Path $offDir 'projects') -ContextTokens 80000) -join "`n"
    Check ($low -match 'CONTEXT \(last turn over 80k tokens[^)]*\): [^\r\n]*docs \(90k\)' -and $low -match 'dev1 \(412k\)') "-ContextTokens 80000 also names docs (90k), between the two limits:`n$low"
    Check ($on -notmatch 'CONTEXT') 'without -SessionRoot (and with -ProcessFile) no transcript is read, so no CONTEXT row'

    # #2376: exactly one USAGE row; no root says "no transcripts"; a failing usage.ps1 says "unreadable" and the sweep goes on.
    $swp = { param($Extra) (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $allProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec' @Extra) -join "`n" }
    $okStub = Join-Path $offDir 'usage-ok.ps1'
    'Write-Output "USAGE: 1,234 tokens this week (from 2026-11-23, day 7), 12% of budget: ok"' | Set-Content -LiteralPath $okStub -Encoding utf8
    $badStub = Join-Path $offDir 'usage-bad.ps1'
    'Write-Error "boom"; exit 1' | Set-Content -LiteralPath $badStub -Encoding utf8
    $u1 = & $swp @('-SessionRoot', (Join-Path $offDir 'projects'), '-UsageScript', $okStub)
    Check ([regex]::Matches($u1, '(?m)^USAGE').Count -eq 1 -and $u1 -match '(?m)^USAGE: 1,234 tokens this week[^\r\n]*12% of budget: ok$') "one USAGE row from usage.ps1's line:`n$u1"
    $u2 = & $swp @('-SessionRoot', (Join-Path $offDir 'projects'), '-UsageScript', $badStub)
    Check ($u2 -match '(?m)^USAGE unreadable$' -and $u2 -match 'seat\(s\) offline') 'a failing usage.ps1 gives "USAGE unreadable" and the sweep still finishes'
    Check ($on -match '(?m)^USAGE: no transcripts$') 'no -SessionRoot: "USAGE: no transcripts", not an error'
    $u3 = & $swp @('-SessionRoot', (Join-Path $offDir 'projects'), '-WeeklyBudget', '1000000000')
    Check ([regex]::Matches($u3, '(?m)^USAGE').Count -eq 1) "the real usage.ps1 on the fixture root gives one USAGE row:`n$u3"

    # #2380: a -SessionRoot ending in a backslash, or holding a space, reaches usage.ps1 unchanged.
    $echoStub = Join-Path $offDir 'usage-echo.ps1'
    'param($SessionRoot, [switch]$Summary, $Now, $WeeklyBudget); Write-Output "USAGE: root=[$SessionRoot]"' | Set-Content -LiteralPath $echoStub -Encoding utf8
    $bsRoot = (Join-Path $offDir 'projects') + '\'
    $u4 = & $swp @('-SessionRoot', $bsRoot, '-UsageScript', $echoStub)
    Check ($u4.Contains("USAGE: root=[$bsRoot]")) "a root ending in a backslash arrives intact:`n$u4"
    $spRoot = Join-Path $offDir 'my projects'
    New-Item -ItemType Directory -Force $spRoot | Out-Null
    $u5 = & $swp @('-SessionRoot', $spRoot, '-UsageScript', $echoStub)
    Check ($u5.Contains("USAGE: root=[$spRoot]")) "a root with a space arrives intact:`n$u5"

    # #1234: the default expected seats are lead, dev1, review and qa; the other roles run as sub-agents.
    $sweep = { param($Procs, $Fixture = $offFixture) (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $Fixture -Now '2026-11-29T12:00:00Z' -ProcessFile $Procs -SeatStateFile $offState) -join "`n" }
    $fourProcs = Join-Path $offDir 'four.json'
    @((Proc 1 'lead'), (Proc 2 'dev1'), (Proc 3 'review'), (Proc 4 'qa')) | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $fourProcs -Encoding utf8
    $four = & $sweep $fourProcs
    Check ($four -notmatch 'SEATS OFFLINE' -and $four -match '0 seat\(s\) offline') "with lead, dev1, review and qa running there's no SEATS OFFLINE row:`n$four"
    $noDev1Procs = Join-Path $offDir 'nodev1.json'
    @((Proc 1 'lead'), (Proc 3 'review'), (Proc 4 'qa')) | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $noDev1Procs -Encoding utf8
    $noDev1 = & $sweep $noDev1Procs
    Check ($noDev1 -match 'SEATS OFFLINE \(no running process; rule 119\): dev1 \(not seen by seat-memory\)' -and $noDev1 -match '1 seat\(s\) offline') "with dev1 missing, SEATS OFFLINE lists it:`n$noDev1"
    $withDev2Procs = Join-Path $offDir 'withdev2.json'
    @((Proc 1 'lead'), (Proc 2 'dev1'), (Proc 3 'review'), (Proc 4 'qa'), (Proc 5 'dev2')) | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $withDev2Procs -Encoding utf8
    $withDev2 = & $sweep $withDev2Procs
    Check ($withDev2 -notmatch 'SEATS OFFLINE' -and $withDev2 -match '(?m)^dev2\b.*not a default seat') "a running dev2 is listed in the idle table, with no suggestion:`n$withDev2"
    # dev2 gone again: the four-process run above; it isn't reported missing unless it's expected.
    Check ($four -notmatch 'dev2') "dev2 gone again isn't reported anywhere:`n$four"
    $wantDev2 = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $fourProcs -SeatStateFile $offState -ExpectedSeats 'lead,dev1,review,qa,dev2') -join "`n"
    Check ($wantDev2 -match 'SEATS OFFLINE \(no running process; rule 119\): dev2 ') "dev2 named in -ExpectedSeats is reported missing:`n$wantDev2"
    # A stale board task: dev2 has an item in progress but no process. The task is reported, not a missing seat.
    $staleFixture = Join-Path $offDir 'stale.json'
    @{ data = @{ repository = @{ pullRequests = @{ nodes = @() }; readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }
            organization = @{ projectV2 = @{ items = @{ nodes = @((Item 950 'dev2' 'In progress'), (Item 951 'windows' 'In progress'), (Item 952 'docs' 'In review'), (Item 953 'spec' 'In progress')) } } } } } | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $staleFixture -Encoding utf8
    $staleOut = & $sweep $fourProcs $staleFixture
    Check ($staleOut -notmatch 'SEATS OFFLINE' -and $staleOut -match 'STALE SEAT TASKS \(not an expected seat, not running\): dev2 #950 In progress' -and $staleOut -match '1 stale seat task\(s\)') "dev2's stale board task is reported, not a missing seat, and neither a board-only Seat nor a docs or spec sub-agent's item is:`n$staleOut"
    $staleRunning = & $sweep $withDev2Procs $staleFixture
    Check ($staleRunning -notmatch 'STALE SEAT TASKS' -and $staleRunning -match 'SEATS AT WORK: .*dev2: #950 In progress') "a running dev2 with an item in progress is at work, not stale:`n$staleRunning"
} finally {
    Remove-Item -Recurse -Force -LiteralPath $offDir -ErrorAction SilentlyContinue
}

# #852: a missing fleet account still exits 2, with its message, in JSON format too.
$noUserDir2 = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-nouser2-$PID"
New-Item -ItemType Directory -Force $noUserDir2 | Out-Null
$fakeGh2 = Join-Path $noUserDir2 'gh.ps1'
Set-Content -LiteralPath $fakeGh2 -Encoding utf8 -Value @'
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') { '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}'; exit 0 }
exit 1
'@
$env:PR_SWEEP_GH = $fakeGh2
$savedAccount2 = $env:MERGE_FLEET_ACCOUNT
Remove-Item Env:\MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue
try {
    $o2 = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Out json -NoBoard) -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $o2 -match "can't tell the fleet's account") "-Out json without a fleet account exits 2 (got $LASTEXITCODE): $o2"
} finally {
    Remove-Item Env:\PR_SWEEP_GH -ErrorAction SilentlyContinue
    if ($savedAccount2) { $env:MERGE_FLEET_ACCOUNT = $savedAccount2 }
    Remove-Item -Recurse -Force -LiteralPath $noUserDir2 -ErrorAction SilentlyContinue
}

# #689: -Out json -NoBoard prints one JSON object, sends no projectV2 query, and exits 0.
$jsonDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-json-$PID"
New-Item -ItemType Directory -Force $jsonDir | Out-Null
$fakeGh = Join-Path $jsonDir 'gh.ps1'
Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value @'
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') {
    $i = [array]::IndexOf($args, '-F')
    $q = Get-Content -Raw -LiteralPath ($args[$i + 1] -replace '^query=@', '')
    Set-Content -LiteralPath (Join-Path $env:FAKE_DIR 'query.txt') -Value $q
    '{"data":{"repository":{"pullRequests":{"nodes":[]},"mergedPrs":{"nodes":[]},"closedIssues":{"nodes":[]},"readyIssues":{"nodes":[]},"leadIssues":{"nodes":[]},"leadPrs":{"nodes":[]}}}}'
    exit 0
}
exit 1
'@
$env:PR_SWEEP_GH = $fakeGh
$env:FAKE_DIR = $jsonDir
$savedAccount = $env:MERGE_FLEET_ACCOUNT
$env:MERGE_FLEET_ACCOUNT = 'fleet-account'
Remove-Item Env:\PR_SWEEP_LIB -ErrorAction SilentlyContinue
try {
    $jsonOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Out json -NoBoard) -join "`n"
    $jsonCode = $LASTEXITCODE
    $parsed = $null
    try { $parsed = $jsonOut | ConvertFrom-Json } catch { }
    Check ($jsonCode -eq 0) "-Out json exits 0 (got $jsonCode)"
    Check ($null -ne $parsed -and $parsed.repo -eq 'mailcrane/mailcrane' -and $null -ne $parsed.generatedAt) "-Out json prints only one JSON object: $jsonOut"
    Check ($null -ne $parsed -and @($parsed.seats).Count -eq 0 -and @($parsed.prs).Count -eq 0) '-NoBoard: no seats (not every seat idle)'
    $sent = Get-Content -Raw -LiteralPath (Join-Path $jsonDir 'query.txt')
    Check ($sent -notmatch 'projectV2' -and $sent -match 'pullRequests') '-NoBoard leaves the project board out of the query'
} finally {
    Remove-Item Env:\PR_SWEEP_GH, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    if ($savedAccount) { $env:MERGE_FLEET_ACCOUNT = $savedAccount } else { Remove-Item Env:\MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force -LiteralPath $jsonDir -ErrorAction SilentlyContinue
}

# #1076: issues and board tasks the lifecycle dropped.
$lifeNow = [datetime]'2026-11-29T20:00:00Z'
$fleet = 'level-98'
function Life-Issue([int] $N, [string[]] $Labels = @(), [object[]] $Comments = @(), [string] $Created = '2026-11-29T08:00:00Z', [string] $LabelledAt = '', [string[]] $Assignees = @(), [string] $Sev = 'sev:2', $Milestone = $null) {
    # An agent-ready issue gets a sev label unless $Sev is '' (#1844: unrated ones are reported, not listed).
    if ($Sev -and $Labels -contains 'agent-ready') { $Labels = @($Labels) + $Sev }
    $events = @()
    if ($LabelledAt) { $events += @{ createdAt = $LabelledAt; label = @{ name = 'agent-ready' } } }
    @{ number = $N; title = "Issue $N"; body = ''; createdAt = $Created; milestone = $Milestone
        labels = @{ nodes = @($Labels | ForEach-Object { @{ name = $_ } }) }
        comments = @{ nodes = $Comments }
        timelineItems = @{ nodes = $events }
        assignees = @{ nodes = @($Assignees | ForEach-Object { @{ login = $_ } }) } }
}
function Spec-Comment([string] $At, [string] $Body = '**mailbot.spec: spec.** What to build.', [string] $Author = $fleet) {
    @{ createdAt = $At; body = $Body; author = @{ login = $Author } }
}
function Board-State([int] $N, [string] $Type, [string] $State, [string] $Status) {
    @{ content = @{ __typename = $Type; number = $N; state = $State }; fieldValues = @{ nodes = @(@{ name = $Status; field = @{ name = 'Status' } }) } }
}
function Life-Data([bool] $Board = $true) {
    $d = @{ data = @{
            openIssues = @{ nodes = @(
                    # Specced 3 h ago, not labelled: flagged.
                    (Life-Issue 801 -Comments @((Spec-Comment '2026-11-29T17:00:00Z'))),
                    # The marker form counts too.
                    (Life-Issue 802 -Comments @((Spec-Comment '2026-11-29T10:00:00Z' "Plan.`n<!-- mailcrane:spec -->"))),
                    # Specced an hour ago: not yet.
                    (Life-Issue 803 -Comments @((Spec-Comment '2026-11-29T19:00:00Z'))),
                    # Held on purpose (post-1.0 too), or already labelled: not flagged.
                    (Life-Issue 804 -Labels @('needs-human') -Comments @((Spec-Comment '2026-11-29T10:00:00Z'))),
                    (Life-Issue 808 -Labels @('post-1.0') -Comments @((Spec-Comment '2026-11-29T10:00:00Z'))),
                    (Life-Issue 805 -Labels @('agent-ready') -Comments @((Spec-Comment '2026-11-29T10:00:00Z'))),
                    # No spec at all, or a "spec" written by someone outside the fleet (rule 96): not flagged.
                    (Life-Issue 806 -Comments @(@{ createdAt = '2026-11-29T10:00:00Z'; body = 'A question.'; author = @{ login = $fleet } })),
                    (Life-Issue 807 -Comments @((Spec-Comment '2026-11-29T10:00:00Z' -Author 'someone')))) }
            repository = @{
                pullRequests = @{ nodes = @(
                        @{ number = 990; author = @{ login = $fleet }; body = "Closes: #702`nPart of #703, #709 and #710"; labels = @{ nodes = @() } },
                        # Someone outside the fleet can't hide a stuck issue by naming it (rule 96).
                        @{ number = 991; author = @{ login = 'someone' }; body = 'Closes #701'; labels = @{ nodes = @() } }) }
                readyIssues = @{ nodes = @(
                        # Ready 8 h, nothing on it (an outsider's PR doesn't count): flagged.
                        (Life-Issue 701 -Labels @('agent-ready') -LabelledAt '2026-11-29T12:00:00Z'),
                        # Named by a fleet PR (Closes:, Part of, a list): not flagged.
                        (Life-Issue 702 -Labels @('agent-ready') -LabelledAt '2026-11-29T08:00:00Z'),
                        (Life-Issue 703 -Labels @('agent-ready') -LabelledAt '2026-11-29T08:00:00Z'),
                        (Life-Issue 709 -Labels @('agent-ready') -LabelledAt '2026-11-29T08:00:00Z'),
                        (Life-Issue 710 -Labels @('agent-ready') -LabelledAt '2026-11-29T08:00:00Z'),
                        # A seat has it In progress, or claimed it (a claim assigns it): not flagged.
                        (Life-Issue 704 -Labels @('agent-ready') -LabelledAt '2026-11-29T08:00:00Z'),
                        (Life-Issue 711 -Labels @('agent-ready') -LabelledAt '2026-11-29T08:00:00Z' -Assignees @('level-98')),
                        # Parked on purpose: not flagged.
                        (Life-Issue 712 -Labels @('agent-ready', 'post-1.0') -LabelledAt '2026-11-29T08:00:00Z'),
                        # wontfix and duplicate hold it too (#1079: label-migrate keeps them while an issue carries one).
                        (Life-Issue 713 -Labels @('agent-ready', 'wontfix') -LabelledAt '2026-11-29T08:00:00Z'),
                        (Life-Issue 714 -Labels @('agent-ready', 'duplicate') -LabelledAt '2026-11-29T08:00:00Z'),
                        # Labelled 5 h ago (the issue is older): not yet.
                        (Life-Issue 705 -Labels @('agent-ready') -Created '2026-11-20T08:00:00Z' -LabelledAt '2026-11-29T15:00:00Z'),
                        # A bug, ready only 7 h, same sev: no longer ahead of the older non-bugs (#1844).
                        (Life-Issue 706 -Labels @('agent-ready', 'bug') -LabelledAt '2026-11-29T13:00:00Z'),
                        # Pipeline work: marked.
                        (Life-Issue 707 -Labels @('agent-ready', 'area:ci') -LabelledAt '2026-11-29T10:00:00Z')) }
            } } }
    if ($Board) {
        $d.data.organization = @{ projectV2 = @{ items = @{ pageInfo = @{ hasNextPage = $false }; nodes = @(
                        (Board-State 704 'Issue' 'OPEN' 'In progress'),
                        # Done long ago but left open on the board: stale, once even if it's on both boards.
                        (Board-State 650 'Issue' 'CLOSED' 'In progress'),
                        (Board-State 650 'Issue' 'CLOSED' 'In progress'),
                        (Board-State 960 'PullRequest' 'MERGED' 'In review'),
                        # Done and marked Done, or still open: fine.
                        (Board-State 651 'Issue' 'CLOSED' 'Done'),
                        (Board-State 652 'Issue' 'OPEN' 'Todo')) } } }
    }
    $d | ConvertTo-Json -Depth 20 | ConvertFrom-Json
}
$life = @(Get-LifecycleRows (Life-Data) $lifeNow $fleet)
$lifeFlags = ($life | ForEach-Object { "$($_.Issue):$($_.Flag)" }) -join ','
Check ($lifeFlags -eq '801:SPECCED-UNLABELLED,802:SPECCED-UNLABELLED,707:READY-UNDISPATCHED,701:READY-UNDISPATCHED,706:READY-UNDISPATCHED,650:STALE-TASK,960:STALE-TASK') "the lifecycle rows, same sev: the oldest first, a bug gets no priority (got '$lifeFlags')"
Check (($life | Where-Object { $_.Issue -eq 801 }).Detail -match 'label-ready\.ps1 801') 'an unlabelled spec names the command that labels it'
Check (($life | Where-Object { $_.Issue -eq 707 }).Detail -match 'pipeline lane') 'pipeline work is marked'
Check (($life | Where-Object { $_.Issue -eq 960 }).Detail -match 'PR merged') 'a stale task says its PR merged'
# #1844: sev order. #901 sev:2 no milestone, #902 sev:1 milestone 2, #903 sev:3 bug, #904 sev:5, #905 unrated,
# #906 sev:1 milestone 1 and newer than #902. Expected, written by hand: 906, 902 (sev 1, milestone), 901 (sev 2),
# 903 (sev 3, though a bug); #904 counted as held; #905 UNRATED.
function Sev-Data($Extra = @()) {
    $d = Life-Data
    $d.data.repository.readyIssues = [pscustomobject]@{ nodes = @(
            (Life-Issue 901 -Labels @('agent-ready') -Sev 'sev:2' -Created '2026-11-01T00:00:00Z' -LabelledAt '2026-11-01T00:00:00Z'),
            (Life-Issue 902 -Labels @('agent-ready') -Sev 'sev:1' -Milestone @{ number = 2; title = 'v10' } -Created '2026-11-02T00:00:00Z' -LabelledAt '2026-11-02T00:00:00Z'),
            (Life-Issue 903 -Labels @('agent-ready', 'bug') -Sev 'sev:3' -Created '2026-10-01T00:00:00Z' -LabelledAt '2026-10-01T00:00:00Z'),
            (Life-Issue 904 -Labels @('agent-ready') -Sev 'sev:5' -Created '2026-10-02T00:00:00Z' -LabelledAt '2026-10-02T00:00:00Z'),
            (Life-Issue 905 -Labels @('agent-ready') -Sev '' -Created '2026-10-03T00:00:00Z' -LabelledAt '2026-10-03T00:00:00Z'),
            (Life-Issue 906 -Labels @('agent-ready') -Sev 'sev:1' -Milestone @{ number = 1; title = 'v2' } -Created '2026-11-20T00:00:00Z' -LabelledAt '2026-11-20T00:00:00Z')) + @($Extra) }
    $d | ConvertTo-Json -Depth 20 | ConvertFrom-Json
}
$sevRows = @(Get-LifecycleRows (Sev-Data) $lifeNow $fleet)
$sevOrder = ($sevRows | Where-Object { $_.Flag -eq 'READY-UNDISPATCHED' } | ForEach-Object { $_.Issue }) -join ','
Check ($sevOrder -eq '906,902,901,903') "sev: READY-UNDISPATCHED orders by sev, then milestone number (not title), then age; sev 4-5 and unrated are left out (got '$sevOrder')"
$heldRow = @($sevRows | Where-Object { $_.Flag -eq 'READY-HELD-SEV' })
Check ($heldRow.Count -eq 1 -and $heldRow[0].Detail -match '^1 more agent-ready issues are sev 4-5' -and $heldRow[0].Issue -eq 904) "sev: one line counts the sev 4-5 issues held back (got '$($heldRow.Detail)')"
$unratedRows = @($sevRows | Where-Object { $_.Flag -eq 'UNRATED' })
Check ($unratedRows.Count -eq 1 -and $unratedRows[0].Issue -eq 905 -and $unratedRows[0].Detail -match 'the lead rates it') 'sev: an agent-ready issue with no sev label gets an UNRATED row'
Check (-not ($sevRows | Where-Object { $_.Flag -eq 'READY-UNDISPATCHED' -and $_.Issue -in 904, 905 })) 'sev: sev 4-5 and unrated issues are never listed as ready'
Check (-not (@(Get-LifecycleRows (Life-Data) $lifeNow $fleet) | Where-Object { $_.Flag -eq 'READY-HELD-SEV' })) 'sev: a count of 0 prints no held line'
# All ready issues sev 4-5: an empty table plus the count line.
$allHeld = Life-Data
$allHeld.data.repository.readyIssues = [pscustomobject]@{ nodes = @(
        (Life-Issue 951 -Labels @('agent-ready') -Sev 'sev:4' -LabelledAt '2026-11-01T00:00:00Z'),
        (Life-Issue 952 -Labels @('agent-ready') -Sev 'sev:5' -LabelledAt '2026-11-01T00:00:00Z')) }
$allHeldRows = @(Get-LifecycleRows $allHeld $lifeNow $fleet | Where-Object { $_.Flag -like 'READY-*' })
Check ($allHeldRows.Count -eq 1 -and $allHeldRows[0].Flag -eq 'READY-HELD-SEV' -and $allHeldRows[0].Detail -match '^2 more') 'sev: all ready issues sev 4-5 gives no ready rows and a count of 2'
# A list still cut off after the last page says so.
$cutData = Sev-Data
$cutData.data.repository.readyIssues | Add-Member -NotePropertyName pageInfo -NotePropertyValue ([pscustomobject]@{ hasNextPage = $true; endCursor = 'x' })
Check (@(Get-LifecycleRows $cutData $lifeNow $fleet | Where-Object { $_.Flag -eq 'READY-TRUNCATED' })[0].Detail -match 'cut off') 'sev: a ready list that is cut off says so in its own row'
# Get-Sev's tricky inputs.
Check ((Get-Sev @('sev:3', 'sev:1', 'bug')) -eq 1) 'sev: two sev labels take the lowest number'
Check ((Get-Sev @('Sev:2')) -eq 2) 'sev: the label matches case-insensitively'
Check ($null -eq (Get-Sev @('sev:10', 'sev:6', 'severity:2', 'sev:'))) 'sev: sev:10, sev:6 and severity:2 are not sev labels'
# A held agent-ready issue is skipped before any sev logic.
$heldIssue = Life-Data
$heldIssue.data.repository.readyIssues = [pscustomobject]@{ nodes = @((Life-Issue 961 -Labels @('agent-ready', 'needs-human') -Sev '' -LabelledAt '2026-11-01T00:00:00Z')) }
Check (@(Get-LifecycleRows $heldIssue $lifeNow $fleet | Where-Object { $_.Flag -in 'UNRATED', 'READY-HELD-SEV' }).Count -eq 0) 'sev: a held issue (needs-human) is neither unrated nor counted'
# Pages: Merge-ReadyPages follows the cursor and keeps the last page's pageInfo.
$readyPaged = [pscustomobject]@{ data = [pscustomobject]@{ repository = [pscustomobject]@{ readyIssues = [pscustomobject]@{
                pageInfo = [pscustomobject]@{ hasNextPage = $true; endCursor = 'c1' }; nodes = @([pscustomobject]@{ number = 1 }) } } } }
$readyAsked = [System.Collections.Generic.List[string]]::new()
Merge-ReadyPages $readyPaged { param($After) $readyAsked.Add($After); [pscustomobject]@{ pageInfo = [pscustomobject]@{ hasNextPage = $false; endCursor = '' }; nodes = @([pscustomobject]@{ number = 2 }) } }
Check (($readyPaged.data.repository.readyIssues.nodes | ForEach-Object { $_.number }) -join ',' -eq '1,2' -and $readyAsked.Count -eq 1 -and $readyAsked[0] -eq 'c1' -and -not $readyPaged.data.repository.readyIssues.pageInfo.hasNextPage) 'sev: further pages of ready issues are merged by cursor'

# Without the board (-NoBoard), only the spec rows: the others would be wrong.
$lifeNoBoard = (@(Get-LifecycleRows (Life-Data $false) $lifeNow $fleet) | ForEach-Object { "$($_.Issue):$($_.Flag)" }) -join ','
Check ($lifeNoBoard -eq '801:SPECCED-UNLABELLED,802:SPECCED-UNLABELLED') "-NoBoard reports only the spec rows (got '$lifeNoBoard')"
# With the fleet's account unknown, no text counts (rule 96): no spec rows, and no PR hides a ready issue.
$unknown = (@(Get-LifecycleRows (Life-Data) $lifeNow '') | Where-Object { $_.Flag -eq 'SPECCED-UNLABELLED' }).Count
Check ($unknown -eq 0) 'with the fleet''s account unknown, no comment counts as a spec'

# #3256: a lead comment with the declined marker, newer than the last full spec, holds the issue. Expected flags written by hand from the rule.
$fullSpec = "**mailbot.spec:**`n<!-- mailcrane:spec -->`n`n## Goal`nx`n## Files`nx`n## Acceptance criteria`nx`n## Tricky inputs`nx`n" +
    "## Who can forge or replay this input, and what does the user see?`nx`n## Test oracle`nx`n## Test steps`nx`n## Emulator`nno"
$declined = "**mailbot.lead:** Decision: not planned as specced.`n<!-- mailcrane:declined -->"
$t0 = '2026-11-29T10:00:00Z'; $t1 = '2026-11-29T12:00:00Z'; $t2 = '2026-11-29T14:00:00Z'
$drift = "**mailbot.spec:** drift: #12 merged since.`n<!-- mailcrane:spec -->`nFiles: one path moved."
$declineData = Life-Data $false
$declineData.data.openIssues = [pscustomobject]@{ nodes = @(
        (Life-Issue 821 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 $declined))),
        (Life-Issue 822 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 $declined), (Spec-Comment $t2 $fullSpec))),
        (Life-Issue 823 -Comments @((Spec-Comment $t0 $declined), (Spec-Comment $t1 $fullSpec))),
        (Life-Issue 824 -Comments @((Spec-Comment $t1 $fullSpec), (Spec-Comment $t1 $declined))),
        (Life-Issue 825 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 $declined -Author 'someone'))),
        (Life-Issue 826 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 $declined), (Spec-Comment $t2 $drift))),
        (Life-Issue 827 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 "$([char]0xFEFF)`r`n$($declined -replace "`n", "`r`n")`r`nWhy."))),
        (Life-Issue 828 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 "**mailbot.lead:** earlier I wrote:`n> <!-- mailcrane:declined -->"))),
        (Life-Issue 829 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 "**mailbot.lead:** Decision: go with the spec's default as written."))),
        (Life-Issue 830 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 $declined), (Spec-Comment $t2 $fullSpec -Author 'someone'))),
        (Life-Issue 831 -Comments @((Spec-Comment $t0 $fullSpec), (Spec-Comment $t1 $declined), (Spec-Comment $t2 '**mailbot.dev1:** noted.')))) }
$declineRows = (@(Get-LifecycleRows ($declineData | ConvertTo-Json -Depth 20 | ConvertFrom-Json) $lifeNow $fleet) | ForEach-Object { "$($_.Issue):$($_.Flag)" }) -join ','
Check ($declineRows -eq '822:SPECCED-UNLABELLED,823:SPECCED-UNLABELLED,824:SPECCED-UNLABELLED,825:SPECCED-UNLABELLED,828:SPECCED-UNLABELLED,829:SPECCED-UNLABELLED') "a lead decline holds a spec back until a new full spec: held 821 (declined), 826 (a drift note after it), 827 (BOM, CRLF), 830 (an outsider's spec), 831 (a later note); not 822 (re-specced), 823 (older), 824 (same time), 825 (an outsider's decline), 828 (quoted), 829 (a decision without the marker) (got '$declineRows')"

# #1822: review's findings on the head put the PR on its owner, not on review; QA's findings likewise.
$oldHead = '1111111111111111111111111111111111111111'
$newHead = '2222222222222222222222222222222222222222'
function Find-Rows([object[]] $Prs, [scriptblock] $Findings = $null, [scriptblock] $QaFindings = $null) {
    $d = @{ data = @{ repository = @{ pullRequests = @{ nodes = $Prs } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
    $asked = [System.Collections.ArrayList]::new()
    # The findings lookups record which PRs they were asked about, to show none is asked needlessly.
    $f = if ($Findings) { { param($pr) [void]$asked.Add("review:$($pr.number)"); & $Findings $pr }.GetNewClosure() } else { $null }
    $q = if ($QaFindings) { { param($pr) [void]$asked.Add("qa:$($pr.number)"); & $QaFindings $pr }.GetNewClosure() } else { $null }
    $r = Get-SweepRows $d $now { param($pr) if ($pr.clearedAt) { [datetime]$pr.clearedAt } else { [bool]$pr.clearedAtHead } } { param($pr) [bool]$pr.qaPassedAtHead } $f $q
    return @{ Rows = $r; Asked = @($asked) }
}
# Findings sit on $oldHead only, as the status does on the reviewed commit.
$onOld = { param($pr) if ($pr.headRefOid -eq $oldHead) { @{ At = [datetime]'2026-11-28T19:05:00Z'; Description = '3 findings, 1 blocking' } } else { $null } }
$fr = Find-Rows @(
    (New-Pr 1901 -Head $oldHead),                                                     # ready, green, findings: owner
    (New-Pr 1902 -Head $newHead),                                                     # no findings: review
    (New-Pr 1903 -Head $newHead -Pushed '2026-11-28T19:20:00Z'),                      # pushed after the findings: review
    (New-Pr 1904 -Head $oldHead -Cleared $true),                                      # cleared after them: the next stage
    (New-Pr 1905 -Head $oldHead -Cleared $true -Files @('android/app/x.kt')),         # cleared, android: QA
    (New-Pr 1906 -Head $oldHead -Draft $true),                                        # draft
    (New-Pr 1907 -Head $oldHead -Checks @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'x' })),  # red
    (New-Pr 1908 -Head $oldHead -Merge 'DIRTY' -Mergeable 'CONFLICTING'),             # conflict
    (New-Pr 1909 -Head $oldHead -Queue @{ state = 'QUEUED'; position = 1 } -Cleared $true)) $onOld
function FRow([int] $N) { $fr.Rows | Where-Object { $_.PR -eq $N } }
Check ((FRow 1901).Waiting -eq 'owner (findings)') "findings at the head: owner (findings) (got '$((FRow 1901).Waiting)')"
Check ((FRow 1901).Notes -match '3 findings, 1 blocking') "the row notes the findings' description (got '$((FRow 1901).Notes)')"
Check ((FRow 1902).Waiting -eq 'review') "no findings: review (got '$((FRow 1902).Waiting)')"
Check ((FRow 1903).Waiting -eq 'review') "a push after the findings (a new head): back to review (got '$((FRow 1903).Waiting)')"
Check ((FRow 1904).Waiting -eq 'lead' -and (FRow 1905).Waiting -eq 'QA') "cleared with old findings: the next stage, lead or QA (got '$((FRow 1904).Waiting)', '$((FRow 1905).Waiting)')"
Check ((FRow 1906).Waiting -eq 'owner (draft)' -and (FRow 1907).Waiting -eq 'owner' -and (FRow 1908).Waiting -eq 'owner' -and (FRow 1909).Waiting -eq 'queue') "draft, red, conflict and queued are unchanged by findings (got '$((FRow 1906).Waiting)', '$((FRow 1907).Waiting)', '$((FRow 1908).Waiting)', '$((FRow 1909).Waiting)')"
Check (($fr.Asked -join ',') -eq 'review:1901,review:1902,review:1903') "findings are asked only for ready, green, uncleared PRs (got '$($fr.Asked -join ',')')"
Check ("$((FRow 1901).Flags)" -notmatch 'READY-TO-QUEUE|QA-STALL') 'a PR with findings is neither ready to queue nor stalled in QA'
# Without a findings lookup (older callers) nothing changes.
$plain = Find-Rows @((New-Pr 1901 -Head $oldHead))
Check (($plain.Rows | Select-Object -First 1).Waiting -eq 'review') 'without a findings lookup a ready, uncleared PR waits on review'

# QA's findings (qa-pass.ps1 -Fail): a cleared, green android PR waits on its owner, with no QA-STALL.
$qaOnOld = { param($pr) if ($pr.headRefOid -eq $oldHead) { @{ At = [datetime]'2026-11-28T18:00:00Z'; Description = '' } } else { $null } }
$qr = Find-Rows @(
    (New-Pr 1911 -Head $oldHead -Cleared $true -ClearedAt '2026-11-28T18:00:00Z' -Files @('android/app/x.kt')),
    (New-Pr 1912 -Head $newHead -Cleared $true -ClearedAt '2026-11-28T18:00:00Z' -Files @('android/app/x.kt')),
    (New-Pr 1913 -Head $oldHead -Cleared $true -QaPassed $true -Files @('android/app/x.kt')),
    (New-Pr 1914 -Head $oldHead -Cleared $true)) $null $qaOnOld
function QRow([int] $N) { $qr.Rows | Where-Object { $_.PR -eq $N } }
Check ((QRow 1911).Waiting -eq 'owner (QA findings)' -and "$((QRow 1911).Flags)" -notmatch 'QA-STALL') "a cleared, green android PR with QA findings at its head: owner (QA findings), no QA-STALL (got '$((QRow 1911).Waiting)', '$((QRow 1911).Flags)')"
Check ((QRow 1912).Waiting -eq 'QA' -and "$((QRow 1912).Flags)" -match 'QA-STALL') "a new head after QA's findings waits on QA again, and stalls (got '$((QRow 1912).Waiting)', '$((QRow 1912).Flags)')"
Check ((QRow 1913).Waiting -eq 'lead' -and (QRow 1914).Waiting -eq 'lead') 'a QA pass, or no android/ files, goes to the lead'
Check (($qr.Asked -join ',') -eq 'qa:1911,qa:1912') "QA's findings are asked only for PRs waiting on QA (got '$($qr.Asked -join ',')')"
# QA's findings answered without a push (findings.ps1 -Qa -Answered, review of #1837): back to QA, and the
# QA-STALL clock starts when they were answered, not at the clearance.
$qaAnswered = { param($pr) if ($pr.number -eq 1915) { @{ AnsweredAt = $now.AddMinutes(-5) } } else { @{ AnsweredAt = $now.AddMinutes(-90) } } }
$ar = Find-Rows @(
    (New-Pr 1915 -Head $oldHead -Cleared $true -ClearedAt '2026-11-28T15:00:00Z' -Files @('android/app/x.kt')),
    (New-Pr 1916 -Head $oldHead -Cleared $true -ClearedAt '2026-11-28T15:00:00Z' -Files @('android/app/x.kt'))) $null $qaAnswered
function ARow([int] $N) { $ar.Rows | Where-Object { $_.PR -eq $N } }
Check ((ARow 1915).Waiting -eq 'QA' -and "$((ARow 1915).Flags)" -notmatch 'QA-STALL') "QA findings answered 5 minutes ago: QA, no QA-STALL (got '$((ARow 1915).Waiting)', '$((ARow 1915).Flags)')"
Check ((ARow 1916).Waiting -eq 'QA' -and "$((ARow 1916).Flags)" -match 'QA-STALL') "QA findings answered 90 minutes ago: QA, and it stalls (got '$((ARow 1916).Waiting)', '$((ARow 1916).Flags)')"

# The owner is busy with findings on its PR, and QA isn't counted busy for a PR with QA findings.
$findData = @{
    data = @{
        repository = @{ pullRequests = @{ nodes = @() }; readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }
        organization = @{ projectV2 = @{ items = @{ nodes = @((Item 1921 'dev1' 'Ready'), (Item 1922 'dev1' 'Ready')) } } }
    }
} | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$findRows = @(
    [pscustomobject]@{ PR = 1921; Waiting = 'owner (findings)'; PushedAt = $sigNow.AddMinutes(-90); PushSource = 'push' },
    [pscustomobject]@{ PR = 1922; Waiting = 'owner (QA findings)'; PushedAt = $sigNow.AddMinutes(-90); PushSource = 'push' })
$findSig = Get-SeatSignals $findData $findRows $sigNow
Check ((@($findSig.Busy['dev1']) -join ',') -eq '#1921 waits on it (owner (findings)),#1922 waits on it (owner (QA findings))') "findings make their owner busy (got '$(@($findSig.Busy['dev1']) -join ',')')"
Check (-not $findSig.Busy.ContainsKey('qa')) 'QA findings are not QA work'
$findIdle = Get-SeatRows $findData $findRows $sigNow ''
Check (-not ($findIdle | Where-Object { $_.Seat -eq 'dev1' })) 'a seat with findings to answer is not idle'

# A failure StatusContext (findings) in the rollup leaves ci-ok's green alone.
$ctx = Find-Rows @((New-Pr 1931 -Head $newHead -Checks @(
            @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/2' },
            @{ __typename = 'StatusContext'; context = 'mailbot-review/findings'; state = 'FAILURE' })))
Check ((($ctx.Rows | Select-Object -First 1).CI) -eq 'green') 'a findings status in the rollup is not a CI failure'

# #1822: pushedDate is null now, so the push time is the head's first CI run (or the newest force push);
# with neither, the commit time, called "committed".
$ciSuite = { param($At, $Event = 'pull_request', $Name = 'CI') @{ workflowRun = @{ createdAt = $At; event = $Event; workflow = @{ name = $Name } } } }
$pushPr = New-Pr 1941 -Pushed '2026-11-28T18:00:00Z' -Suites @(
    (& $ciSuite '2026-11-28T19:12:00Z' 'pull_request_target' 'QA gate'),
    (& $ciSuite '2026-11-28T19:10:00Z'),
    (& $ciSuite '2026-11-28T19:25:00Z'),   # a later CI suite on the same head (a re-run or the queue): not the push
    (& $ciSuite '2026-11-28T19:11:00Z' 'pull_request' 'Other'))
$pt = Get-PushTime ($pushPr | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
Check ($pt.Kind -eq 'push' -and $pt.At -eq [datetime]::Parse('2026-11-28T19:10:00Z').ToUniversalTime()) "the push time is the head's first CI run, not the commit time (got $($pt.Kind) $($pt.At.ToString('o')))"
$forcePr = New-Pr 1942 -Pushed '2026-11-28T18:00:00Z' -Suites @((& $ciSuite '2026-11-28T19:10:00Z')) -Timeline @(@{ __typename = 'HeadRefForcePushedEvent'; createdAt = '2026-11-28T19:15:00Z' })
$pt = Get-PushTime ($forcePr | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
Check ($pt.Kind -eq 'push' -and $pt.At.ToString('HH:mm') -eq '19:15') "a later force push wins (got $($pt.At.ToString('HH:mm')))"
$commitPr = New-Pr 1943 -Pushed '2026-11-28T19:20:00Z' -Suites @((& $ciSuite '2026-11-28T19:22:00Z' 'pull_request_target' 'QA gate'))
$pt = Get-PushTime ($commitPr | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
Check ($pt.Kind -eq 'commit' -and $pt.At.ToString('HH:mm') -eq '19:20') "with no CI run and no force push, the commit time, marked as such (got $($pt.Kind) $($pt.At.ToString('HH:mm')))"
# An older force push and a newer head with no CI run yet: the new commit's time, never the old force push.
$staleForce = New-Pr 1944 -Pushed '2026-11-28T19:20:00Z' -Timeline @(@{ __typename = 'HeadRefForcePushedEvent'; createdAt = '2026-11-28T09:00:00Z' })
$pt = Get-PushTime ($staleForce | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
Check ($pt.Kind -eq 'commit' -and $pt.At.ToString('HH:mm') -eq '19:20') "an older force push isn't the new head's push (got $($pt.Kind) $($pt.At.ToString('HH:mm')))"
$freshForce = New-Pr 1945 -Pushed '2026-11-28T08:00:00Z' -Timeline @(@{ __typename = 'HeadRefForcePushedEvent'; createdAt = '2026-11-28T19:21:00Z' })
$pt = Get-PushTime ($freshForce | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
Check ($pt.Kind -eq 'push' -and $pt.At.ToString('HH:mm') -eq '19:21') "a force push newer than the commit is the push, before CI starts (got $($pt.Kind) $($pt.At.ToString('HH:mm')))"
# A CI run made for an earlier PR on the same commit doesn't count; this PR's own run does.
$reopened = New-Pr 1946 -Pushed '2026-11-26T10:00:00Z' -Suites @((& $ciSuite '2026-11-26T10:01:00Z'), (& $ciSuite '2026-11-28T19:02:00Z'))
$reopened.createdAt = '2026-11-28T19:01:00Z'
$pt = Get-PushTime ($reopened | ConvertTo-Json -Depth 20 | ConvertFrom-Json)
Check ($pt.Kind -eq 'push' -and $pt.At.ToString('MM-dd HH:mm') -eq '11-28 19:02') "a run from before the PR was opened is ignored (got $($pt.Kind) $($pt.At.ToString('MM-dd HH:mm')))"
# Ejected at 19:10Z, pushed at 19:15Z (its CI run): not ejected any more, in any time zone.
$ejectPushed = New-Pr 1947 -Pushed '2026-11-28T18:00:00Z' -Suites @((& $ciSuite '2026-11-28T19:15:00Z')) -Timeline @(
    @{ __typename = 'AddedToMergeQueueEvent'; createdAt = '2026-11-28T19:00:00Z' },
    @{ __typename = 'RemovedFromMergeQueueEvent'; createdAt = '2026-11-28T19:10:00Z'; reason = 'merge_conflict' })
$ej = (Find-Rows @($ejectPushed)).Rows | Select-Object -First 1
Check ("$($ej.Flags)" -notmatch 'QUEUE-EJECTED') "a push after an ejection clears it, compared in UTC (got '$($ej.Flags)')"
$pushRows = (Find-Rows @($pushPr, $commitPr)).Rows
Check ((($pushRows | Where-Object { $_.PR -eq 1941 }).PushSource) -eq 'push' -and (($pushRows | Where-Object { $_.PR -eq 1943 }).PushSource) -eq 'commit') 'the rows carry where their push time came from'
Check ("$(($pushRows | Where-Object { $_.PR -eq 1941 }).Flags)" -notmatch 'NO-CI') 'a head with CI is not NO-CI'
$commitData = @{
    data = @{
        repository = @{ pullRequests = @{ nodes = @() }; readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }
        organization = @{ projectV2 = @{ items = @{ nodes = @((Item 1951 'dev1' 'Ready'), (Item 1952 'qa' 'Ready')) } } }
    }
} | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$cs = Get-SeatSignals $commitData @([pscustomobject]@{ PR = 1951; Waiting = 'review'; PushedAt = $sigNow.AddMinutes(-5); PushSource = 'commit' }) $sigNow
Check ((@($cs.Busy['dev1']) -join ',') -eq '#1951 committed 11:25') "a commit time is called a commit, not a push (got '$(@($cs.Busy['dev1']) -join ',')')"
$cIdle = Get-SeatRows $commitData @([pscustomobject]@{ PR = 1951; Waiting = 'review'; PushedAt = $sigNow.AddMinutes(-45); PushSource = 'commit' }) $sigNow ''
Check ((($cIdle | Where-Object { $_.Seat -eq 'dev1' }).Evidence) -match 'last commit #1951 at 10:45, push time unknown') "the idle evidence says commit (got '$(($cIdle | Where-Object { $_.Seat -eq 'dev1' }).Evidence)')"

# #1822, live: the sweep asks for findings only for a ready, green, uncleared head, through the fake gh.
$liveDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-findings-$PID"
New-Item -ItemType Directory -Force $liveDir | Out-Null
$sha = @{ draft = 'd' * 40; red = 'e' * 40; queued = 'f' * 40; cleared = 'c' * 40; found = 'a' * 40; plain = 'b' * 40; qafound = '9' * 40; waitqa = '8' * 40; failed = '7' * 40 }
$green = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; completedAt = '2026-11-28T19:00:00Z'; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/1/job/2' })
$livePrs = @(
    (New-Pr 1961 -Head $sha.draft -Draft $true),
    (New-Pr 1962 -Head $sha.red -Checks @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/5/job/6' })),
    (New-Pr 1963 -Head $sha.queued -Queue @{ state = 'QUEUED'; position = 1 }),
    (New-Pr 1964 -Head $sha.cleared -Checks $green),
    (New-Pr 1965 -Head $sha.found -Checks $green),
    (New-Pr 1966 -Head $sha.plain -Checks $green),
    (New-Pr 1967 -Head $sha.qafound -Checks $green -Files @('android/app/x.kt')),
    (New-Pr 1968 -Head $sha.waitqa -Checks $green -Files @('android/app/x.kt')),
    (New-Pr 1969 -Head $sha.failed -Checks $green))
foreach ($p in $livePrs) { $p.baseRefName = 'main'; $p.author = @{ login = 'fleet-account' }; $p.body = '' }
@{ data = @{ repository = @{ pullRequests = @{ nodes = $livePrs }; mergedPrs = @{ nodes = @() }; closedIssues = @{ nodes = @() }
            readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } }; openIssues = @{ nodes = @() } } } |
    ConvertTo-Json -Depth 30 | Set-Content -LiteralPath (Join-Path $liveDir 'graphql.json') -Encoding utf8
$st = { param($ctx, $state) "{`"context`":`"$ctx`",`"state`":`"$state`",`"created_at`":`"2026-11-28T19:05:00Z`",`"creator`":{`"login`":`"fleet-account`"}}" }
Set-Content -LiteralPath (Join-Path $liveDir "status-$($sha.cleared).json") -Encoding utf8 -Value "[$(& $st 'mailbot-review/cleared' 'success')]"
Set-Content -LiteralPath (Join-Path $liveDir "status-$($sha.found).json") -Encoding utf8 -Value "[$(& $st 'mailbot-review/findings' 'failure')]"
Set-Content -LiteralPath (Join-Path $liveDir "status-$($sha.qafound).json") -Encoding utf8 -Value "[$(& $st 'mailbot-qa/findings' 'failure'),$(& $st 'mailbot-review/cleared' 'success')]"
Set-Content -LiteralPath (Join-Path $liveDir "status-$($sha.waitqa).json") -Encoding utf8 -Value "[$(& $st 'mailbot-review/cleared' 'success')]"
Set-Content -LiteralPath (Join-Path $liveDir "fail-$($sha.failed)") -Value 'x'
$fakeGh = Join-Path $liveDir 'gh.ps1'
Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value @'
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') { Get-Content -Raw -LiteralPath (Join-Path $env:FAKE_DIR 'graphql.json'); exit 0 }
if ($args[0] -eq 'api' -and "$($args[1])" -match '/actions/runs/\d+$') { '.github/workflows/ci.yml'; exit 0 }
if ($args[0] -eq 'api' -and "$($args[1])" -match '/commits/([0-9a-f]{40})/statuses') {
    Add-Content -LiteralPath (Join-Path $env:FAKE_DIR 'status-calls.txt') -Value $Matches[1]
    if (Test-Path (Join-Path $env:FAKE_DIR "fail-$($Matches[1])")) { exit 1 }
    $f = Join-Path $env:FAKE_DIR "status-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw -LiteralPath $f } else { '[]' }
    exit 0
}
exit 1
'@
$env:PR_SWEEP_GH = $fakeGh
$env:FAKE_DIR = $liveDir
$savedAccount = $env:MERGE_FLEET_ACCOUNT
$env:MERGE_FLEET_ACCOUNT = 'fleet-account'
Remove-Item Env:\PR_SWEEP_LIB -ErrorAction SilentlyContinue
try {
    $liveOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Out json -NoBoard -Now '2026-11-28T19:30:00Z') -join "`n"
    $live = $null
    try { $live = $liveOut | ConvertFrom-Json } catch { }
    function LRow([int] $N) { @($live.prs) | Where-Object { $_.PR -eq $N } }
    Check ($null -ne $live) "the live sweep prints its JSON: $liveOut"
    Check ((LRow 1965).Waiting -eq 'owner (findings)' -and (LRow 1966).Waiting -eq 'review' -and (LRow 1964).Waiting -eq 'lead') "live: findings by the fleet account at the head give owner (findings) (got '$((LRow 1965).Waiting)', '$((LRow 1966).Waiting)', '$((LRow 1964).Waiting)')"
    Check ((LRow 1967).Waiting -eq 'owner (QA findings)') "live: QA findings give owner (QA findings) (got '$((LRow 1967).Waiting)')"
    $calls = @(Get-Content -LiteralPath (Join-Path $liveDir 'status-calls.txt') | Group-Object | ForEach-Object { "$($_.Name.Substring(0, 1)):$($_.Count)" } | Sort-Object)
    # #2073: each head's statuses are read once per run, however many of the four questions it decides; a failed
    # read is cached too (not retried), and the row is the usual review row.
    Check (($calls -join ',') -eq '7:1,8:1,9:1,a:1,b:1,c:1,d:1,e:1,f:1') "live: exactly one statuses call per head, including the QA-waiting PR and the failed read (got '$($calls -join ',')')"
    Check ((LRow 1968).Waiting -eq 'QA') "live: a cleared android head with no QA pass waits on QA (got '$((LRow 1968).Waiting)')"
    Check ((LRow 1969).Waiting -eq 'review') "live: a failed statuses read gives the usual review row (got '$((LRow 1969).Waiting)')"
} finally {
    Remove-Item Env:\PR_SWEEP_GH, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    if ($savedAccount) { $env:MERGE_FLEET_ACCOUNT = $savedAccount } else { Remove-Item Env:\MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force -LiteralPath $liveDir -ErrorAction SilentlyContinue
}

# MEMORY LOW (#1971): a row under 2 GB available naming the 5 processes using the most; none at 2 GB, with
# -NoMemory, or with -Json and no stub (the real memory never decides). A warning: it doesn't fail the sweep.
$memDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-memory-$PID"
New-Item -ItemType Directory -Force $memDir | Out-Null
try {
    $memFixture = Join-Path $memDir 'prs.json'
    Set-Content -LiteralPath $memFixture -Encoding utf8 -Value '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}'
    $sweepScript = Join-Path $PSScriptRoot 'pr-sweep.ps1'
    $memOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Json $memFixture -NoBoard -NoBus -NoHeavy -MemoryFreeMB 1500 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $code = $LASTEXITCODE
    $row = @($memOut -split "`n" | Where-Object { $_ -like 'MEMORY LOW:*' })
    $named = if ($row.Count -eq 1) { @(($row[0] -replace '^.*using the most: ', '' -replace '\. Claude Code.*$', '') -split '; ' | Where-Object { $_ -match '^.+ \d+ \d+ MB$' }).Count } else { 0 }
    Check ($row.Count -eq 1 -and $row[0] -match '^MEMORY LOW: 1500 MB available' -and $named -eq 5) "pr-sweep prints MEMORY LOW under 2 GB with 5 processes (name pid MB): $memOut"
    Check ($memOut -match 'memory is low') "MEMORY LOW is in the summary"
    # #2066: under 2.5 GB the row suggests `gradlew --stop`; at 2.5 GB there is no row. A process list with two daemons fixes the count.
    $gradleProcs = Join-Path $memDir 'procs.json'
    @(@{ ProcessId = 11; ParentProcessId = 1; Name = 'java.exe'; CommandLine = 'java org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.9'; WorkingSetSize = 600MB },
      @{ ProcessId = 12; ParentProcessId = 1; Name = 'java.exe'; CommandLine = 'java org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.9'; WorkingSetSize = 400MB },
      @{ ProcessId = 13; ParentProcessId = 1; Name = 'java.exe'; CommandLine = 'java -jar something.jar'; WorkingSetSize = 900MB }) | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $gradleProcs -Encoding utf8
    $memOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Json $memFixture -NoBoard -NoBus -NoHeavy -MemoryFreeMB 2300 -ProcessFile $gradleProcs 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($memOut -match 'MEMORY LOW: 2300 MB available \(under 2560\)' -and $memOut -match '2 Gradle daemon\(s\) hold 1000 MB: run `gradlew --stop`' -and $memOut -notmatch 'hold heavy jobs') "2.3 GB suggests gradlew --stop with the daemons, no hold: $memOut"
    $memOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Json $memFixture -NoBoard -NoBus -NoHeavy -MemoryFreeMB 1500 -ProcessFile $gradleProcs 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $code = $LASTEXITCODE
    Check ($memOut -match 'gradlew --stop' -and $memOut -match 'hold heavy jobs') "1.5 GB suggests gradlew --stop and holding heavy jobs: $memOut"
    $memOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Json $memFixture -NoBoard -NoBus -NoHeavy -MemoryFreeMB 2560 -ProcessFile $gradleProcs 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($memOut -notmatch 'MEMORY LOW' -and $memOut -notmatch 'memory is low') "no MEMORY LOW at 2.5 GB available: $memOut"
    Check ($LASTEXITCODE -eq $code) "MEMORY LOW doesn't change the sweep's exit code ($code with it, $LASTEXITCODE without)"
    $memOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Json $memFixture -NoBoard -NoBus -NoHeavy -MemoryFreeMB 1500 -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($memOut -notmatch 'MEMORY LOW') "-NoMemory skips the memory check: $memOut"
    $memOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Json $memFixture -NoBoard -NoBus -NoHeavy 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($memOut -notmatch 'MEMORY LOW') "-Json without -MemoryFreeMB doesn't read the real memory: $memOut"
} finally {
    Remove-Item -Recurse -Force -LiteralPath $memDir -ErrorAction SilentlyContinue
}

# #2012: NIGHTLY-FAILED, FLAKY-UNSPECCED, FINDINGS-STALE and TUNNEL-DOWN, each present with its trigger and
# absent without it, and a failed read an "unknown" row rather than an error.
$aNow = [datetime]::Parse('2026-12-12T12:00:00Z').ToUniversalTime()
$failedRun = @{ databaseId = 9; status = 'completed'; conclusion = 'failure'; url = 'https://github.com/o/n/actions/runs/9'; createdAt = '2026-12-12T02:30:00Z' }
$goodRun = @{ databaseId = 8; status = 'completed'; conclusion = 'success'; url = 'https://github.com/o/n/actions/runs/8'; createdAt = '2026-12-11T02:30:00Z' }
$nr = @(Get-NightlyRows @($goodRun, $failedRun) @('android-release'))
Check ($nr.Count -eq 1 -and $nr[0].Flag -eq 'NIGHTLY-FAILED' -and $nr[0].Detail -match 'runs/9' -and $nr[0].Detail -match 'android-release') "NIGHTLY-FAILED names the run link and the failing job (got $($nr.Detail))"
Check (@(Get-NightlyRows @($failedRun, @{ databaseId = 10; status = 'completed'; conclusion = 'success'; url = 'u'; createdAt = '2026-12-12T09:00:00Z' }) @()).Count -eq 0) 'NIGHTLY-FAILED is absent when the newest scheduled run succeeded'
Check (@(Get-NightlyRows @(@{ databaseId = 10; status = 'in_progress'; conclusion = ''; url = 'u'; createdAt = '2026-12-12T09:00:00Z' }) @()).Count -eq 0) 'NIGHTLY-FAILED is absent while the newest run has not concluded'
Check (@(Get-NightlyRows @(@{ databaseId = 11; status = 'completed'; conclusion = 'timed_out'; url = 'u'; createdAt = '2026-12-12T02:30:00Z' }) @()).Count -eq 1) 'NIGHTLY-FAILED also fires for a timed-out run'
$nu = @(Get-NightlyRows $null $null)
Check ($nu.Count -eq 1 -and $nu[0].Detail -match '^unknown') 'NIGHTLY-FAILED is an unknown row when gh failed'
$nj = @(Get-NightlyRows @($failedRun) $null)
Check ($nj.Count -eq 1 -and $nj[0].Detail -match 'failing job unknown') 'NIGHTLY-FAILED still shows when only the job read failed'

$iss = @(
    @{ number = 1; title = 'flaky test in sync'; labels = @(); createdAt = '2026-12-12T11:00:00Z' },
    @{ number = 2; title = 'intermittent sync failure'; labels = @(@{ name = 'flaky' }); createdAt = '2026-12-12T11:00:00Z' },
    @{ number = 3; title = 'flake in the store'; labels = @(@{ name = 'agent-ready' }); createdAt = '2026-12-12T11:00:00Z' },
    @{ number = 4; title = 'flaky but new'; labels = @(); createdAt = '2026-12-12T11:45:00Z' },
    @{ number = 5; title = 'unrelated'; labels = @(); createdAt = '2026-12-12T08:00:00Z' },
    @{ number = 6; title = 'flaky but held'; labels = @(@{ name = 'needs-human' }); createdAt = '2026-12-12T08:00:00Z' },
    @{ number = 7; title = 'a flakiness story'; labels = @(); createdAt = '2026-12-12T11:00:00Z' }
)
$fl = (@(Get-FlakyRows $iss $aNow @('needs-human')) | ForEach-Object { $_.Ref }) -join ','
Check ($fl -eq '#1,#2,#7') "FLAKY-UNSPECCED: title or label, over 30 min, not agent-ready, not held (got '$fl')"
Check (@(Get-FlakyRows $null $aNow @())[0].Detail -match '^unknown') 'FLAKY-UNSPECCED is an unknown row when gh failed'

function New-ThreadPr([string] $Head, [string[]] $Threads, [string[]] $Resolved = @(), [string[]] $Labels = @('fleet'), [string[]] $Replies = @(), [bool] $Draft = $false) {
    @{ number = 77; isDraft = $Draft; labels = @{ nodes = @($Labels | ForEach-Object { @{ name = $_ } }) }
        commits = @{ nodes = @(@{ commit = @{ committedDate = $Head } }) }
        reviewThreads = @{ nodes = @(@($Threads | ForEach-Object { @{ isResolved = $false; comments = @{ nodes = (@(@{ createdAt = $_; body = '**mailbot.review:** finding' }) + @($Replies | ForEach-Object { @{ createdAt = $_; body = '**mailbot.dev1:** Fixed in abc1234' } })) } } }) +
                @($Resolved | ForEach-Object { @{ isResolved = $true; comments = @{ nodes = @(@{ createdAt = $_ }) } } })) } }
}
function Stale-Data($Pr) { @{ data = @{ repository = @{ pullRequests = @{ nodes = @($Pr) } } } } }
$f50 = @(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T11:10:00Z'))) $aNow)
Check ($f50.Count -eq 1 -and $f50[0].Flag -eq 'FINDINGS-STALE' -and $f50[0].Detail -notmatch 're-dispatch') "FINDINGS-STALE at 50 min is flagged without a re-dispatch (got $($f50.Detail))"
$f100 = @(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T10:20:00Z'))) $aNow)
Check ($f100.Count -eq 1 -and $f100[0].Detail -match 're-dispatch') 'FINDINGS-STALE at 100 min says to re-dispatch'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T11:30:00Z'))) $aNow).Count -eq 0) 'FINDINGS-STALE is absent at 30 min'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T11:00:00Z' @('2026-12-12T10:00:00Z'))) $aNow).Count -eq 0) 'FINDINGS-STALE is absent once a push is newer than the thread'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @() @('2026-12-12T10:00:00Z'))) $aNow).Count -eq 0) 'FINDINGS-STALE is absent when every thread is resolved'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T10:00:00Z') -Labels @('bug'))) $aNow).Count -eq 0) 'FINDINGS-STALE skips a PR that is not a fleet PR'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T13:00:00Z'))) $aNow).Count -eq 0) 'FINDINGS-STALE: a thread dated in the future (clock skew) is never stale'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T14:00:00Z' @('2026-12-12T10:00:00Z'))) $aNow).Count -eq 0) 'FINDINGS-STALE: a head commit dated in the future (clock skew) is no stale finding'

# Review's thread, then the owner's "Fixed in" reply after the fixing push: answered, whatever the reply's age.
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T10:30:00Z' @('2026-12-12T10:00:00Z') -Replies @('2026-12-12T10:40:00Z'))) $aNow).Count -eq 0) 'FINDINGS-STALE: an owner reply after the push answers the thread'
# The finding comes after the push and the owner's reply is from before it: still waiting on the owner.
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T10:00:00Z') -Replies @('2026-12-12T08:00:00Z'))) $aNow).Count -eq 1) 'FINDINGS-STALE: an owner reply from before the push does not answer it'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T10:00:00Z') -Draft $true)) $aNow).Count -eq 0) 'FINDINGS-STALE skips a draft'
Check (@(Get-FindingsStaleRows (Stale-Data (New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T10:00:00Z') -Labels @('fleet', 'needs-human'))) $aNow @('needs-human')).Count -eq 0) 'FINDINGS-STALE skips a PR with a held label'
$trunc = @(Get-FlakyRows @() $aNow @() $true)
Check ($trunc.Count -eq 1 -and $trunc[0].Detail -match '^unknown: a search hit its limit') 'FLAKY-UNSPECCED says unknown when a search hit its limit'
# A head committed before the thread but pushed after it (its CI run starts then) has had a push since.
$pushedPr = New-ThreadPr '2026-12-12T09:00:00Z' @('2026-12-12T10:00:00Z')
$pushedPr.commits.nodes[0].commit.checkSuites = @{ nodes = @(@{ workflowRun = @{ createdAt = '2026-12-12T10:50:00Z'; event = 'pull_request'; workflow = @{ name = 'CI' } } }) }
Check (@(Get-FindingsStaleRows (Stale-Data $pushedPr) $aNow).Count -eq 0) 'FINDINGS-STALE: a head pushed after the thread (commit made before it) is not stale'

# #2591: FINDINGS-STALE notifies. Over 30 min one nudge to the owner seat, over 90 one alert to the lead, each once
# per PR head; nothing without -Notify; a failed send is not recorded. A stub Invoke-Bus records (to, content).
$fsDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-findings-$PID"
New-Item -ItemType Directory -Force $fsDir | Out-Null
$fsLedger = Join-Path $fsDir 'pr-sweep-findings.json'
$script:busSent = New-Object Collections.ArrayList
$script:busFailTo = ''
$script:busFailWith = 'bus proof failed (the connection was refused)'
$origInvokeBus = ${function:Invoke-Bus}
function Invoke-Bus([string] $Method, [string] $Path, $Body = $null) {
    if ($Method -ne 'POST') { throw "unexpected bus call $Method $Path" }
    if ($Path -eq 'message/direct') { $to = $Body.to; $from = $Body.from }
    elseif ($Path -eq 'message' -and $Body.channel -eq 'alerts') { $to = '#alerts'; $from = $Body.sender }
    else { throw "unexpected bus call $Method $Path" }
    if ($script:busFailTo -and $to -eq $script:busFailTo) { throw $script:busFailWith }
    [void]$script:busSent.Add(@{ To = $to; Content = $Body.content; From = $from })
    return @{ ok = $true }
}
function New-FsPr([string] $Thread, [string] $Head = ('a' * 40)) {
    $p = New-ThreadPr '2026-12-12T09:00:00Z' @($Thread)
    if ($Head) { $p.headRefOid = $Head }
    return $p
}
function Invoke-FsStep($Pr, [hashtable] $Seat = @{ 77 = 'dev1' }, [bool] $Notify = $true) {
    $script:busSent.Clear()
    return (Invoke-FindingsStaleStep (Stale-Data $Pr) $aNow @() $Seat $Notify $fsLedger)
}
function Sent-To([string] $To) { return @($script:busSent | Where-Object { $_.To -eq $To }).Count }
try {
    # 31 min: one nudge to the owner, no alert; recorded under the head.
    $r = Invoke-FsStep (New-FsPr '2026-12-12T11:29:00Z')
    Check ((Sent-To 'mailbot.dev1') -eq 1 -and (Sent-To '#alerts') -eq 0 -and $script:busSent.Count -eq 1) "31 min: 1 nudge, 0 alerts (got $($script:busSent.Count) sends)"
    Check ($script:busSent[0].From -eq 'mailbot.lead' -and $script:busSent[0].Content -match '^FINDINGS-STALE #77 ' -and $script:busSent[0].Content -notmatch "[`r`n|@]") "the nudge names the PR on one line, no | or @ (got '$($script:busSent[0].Content)')"
    Check (@($r.Rows).Count -eq 1 -and $r.Rows[0].Flag -eq 'FINDINGS-STALE' -and $r.Rows[0].Detail -notmatch 're-dispatch') 'the row is there at 31 min, without a re-dispatch'
    $led = Get-Content -Raw $fsLedger | ConvertFrom-Json
    Check ("$($led.schema)" -eq '1' -and @($led.sent.PSObject.Properties.Name) -contains "77|$('a' * 40)|nudge") 'the ledger records the nudge under the PR and head'
    # A second sweep on the same head sends nothing more.
    $null = Invoke-FsStep (New-FsPr '2026-12-12T11:29:00Z')
    Check ($script:busSent.Count -eq 0) "a second sweep on the same head sends nothing (got $($script:busSent.Count))"
    # Later, over 90 min on that head: only the alert, once.
    $null = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z')
    Check ((Sent-To '#alerts') -eq 1 -and (Sent-To 'mailbot.dev1') -eq 0) "91 min after a nudge: only the lead alert (got $($script:busSent.Count) sends)"
    Check ($script:busSent[0].Content -match 'FINDINGS-STALE #77 .*owner: mailbot\.dev1') "the alert names the owner (got '$($script:busSent[0].Content)')"
    $null = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z')
    Check ($script:busSent.Count -eq 0) 'and not again'
    # A push (a new head) starts both again; the old head's entries don't block it.
    $null = Invoke-FsStep (New-FsPr '2026-12-12T11:29:00Z' ('b' * 40))
    Check ((Sent-To 'mailbot.dev1') -eq 1 -and $script:busSent.Count -eq 1) "a new head gets 1 more nudge (got $($script:busSent.Count) sends)"
    # A fresh ledger at 91 min (the sweep was down from 20 to 91 min): the nudge and the alert in one pass.
    Remove-Item -Force $fsLedger
    $null = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z')
    Check ((Sent-To 'mailbot.dev1') -eq 1 -and (Sent-To '#alerts') -eq 1 -and $script:busSent.Count -eq 2) "91 min: 1 nudge and 1 alert (got $($script:busSent.Count) sends)"
    # Without -Notify nothing is sent and the ledger is not written.
    Remove-Item -Force $fsLedger
    $r = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z') -Notify $false
    Check ($script:busSent.Count -eq 0 -and -not (Test-Path $fsLedger) -and @($r.Rows).Count -eq 1) 'without -Notify: no send, no ledger, the row still shows'
    # A failed send is not recorded, and the next sweep tries again; the row is unchanged.
    $script:busFailTo = '#alerts'
    $r = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z')
    Check ((Sent-To 'mailbot.dev1') -eq 1 -and @($r.Lines | Where-Object { $_ -match 'alert to #alerts not sent' }).Count -eq 1 -and @($r.Rows).Count -eq 1) "a failed alert says so; the nudge still went (got '$($r.Lines -join ' / ')')"
    Check (@((Get-Content -Raw $fsLedger | ConvertFrom-Json).sent.PSObject.Properties.Name | Where-Object { $_ -like '*|alert' }).Count -eq 0) 'the failed alert is not in the ledger'
    $script:busFailTo = ''
    $null = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z')
    Check ((Sent-To '#alerts') -eq 1 -and $script:busSent.Count -eq 1) "the next sweep sends the alert that failed, and only it (got $($script:busSent.Count))"
    Check ($script:busSent[0].From -eq 'mailbot.lead' -and $script:busSent[0].Content -match 'for the lead') 'the alert is posted in alerts as mailbot.lead, for the lead'
    # A send that failed after its request went out may have arrived: recorded, not sent again on every sweep.
    Remove-Item -Force $fsLedger
    $script:busFailTo = 'mailbot.dev1'; $script:busFailWith = 'bus slow (call: timed out)'
    $r = Invoke-FsStep (New-FsPr '2026-12-12T11:29:00Z')
    Check (@($r.Lines | Where-Object { $_ -match 'may not have arrived' }).Count -eq 1) "a call that timed out says it may not have arrived (got '$($r.Lines -join ' / ')')"
    $script:busFailTo = ''; $script:busFailWith = 'bus proof failed (the connection was refused)'
    $null = Invoke-FsStep (New-FsPr '2026-12-12T11:29:00Z')
    Check ($script:busSent.Count -eq 0) 'and it is not sent again on the next sweep'
    # After a bus failure the rest of the sweep's sends wait: two PRs due, the bus refuses, one attempt only.
    Remove-Item -Force $fsLedger
    $script:busCalls = 0
    $countingBus = ${function:Invoke-Bus}
    function Invoke-Bus([string] $Method, [string] $Path, $Body = $null) { $script:busCalls++; throw 'bus proof failed (the connection was refused)' }
    $two = Stale-Data (New-FsPr '2026-12-12T10:29:00Z')
    $second = New-FsPr '2026-12-12T10:29:00Z' ('d' * 40); $second.number = 78
    $two.data.repository.pullRequests.nodes += $second
    $r = Invoke-FindingsStaleStep $two $aNow @() @{ 77 = 'dev1'; 78 = 'dev2' } $true $fsLedger
    Check ($script:busCalls -eq 1 -and @($r.Lines | Where-Object { $_ -match 'the bus failed earlier' }).Count -eq 3) "a refused bus is tried once per sweep, the other sends wait (got $($script:busCalls) calls: '$($r.Lines -join ' / ')')"
    ${function:Invoke-Bus} = $countingBus
    # A row that cleared (thread resolved, or answered by a push) sends nothing.
    Remove-Item -Force $fsLedger
    $cleared = New-ThreadPr '2026-12-12T09:00:00Z' @() @('2026-12-12T10:00:00Z'); $cleared.headRefOid = 'c' * 40
    $r = Invoke-FsStep $cleared
    Check ($script:busSent.Count -eq 0 -and @($r.Rows).Count -eq 0) 'a cleared row sends nothing'
    # No owner seat (or one of review or lead): no nudge, the row says so; the lead alert still goes at 91 min.
    foreach ($seat in @(@{}, @{ 77 = 'review' }, @{ 77 = 'lead' }, @{ 77 = 'human' }, @{ 77 = 'coach' })) {
        Remove-Item -Force $fsLedger -ErrorAction SilentlyContinue
        $r = Invoke-FsStep (New-FsPr '2026-12-12T11:29:00Z') $seat
        Check ($script:busSent.Count -eq 0 -and $r.Rows[0].Detail -match 'No owner seat, so no nudge') "owner '$($seat[77])': no nudge, and the row says so (got '$($r.Rows[0].Detail)')"
    }
    Remove-Item -Force $fsLedger -ErrorAction SilentlyContinue
    $null = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z') @{}
    Check ((Sent-To '#alerts') -eq 1 -and $script:busSent.Count -eq 1 -and $script:busSent[0].Content -match 'owner: no owner seat') 'with no owner the lead still gets the alert'
    # No head id: nothing can be keyed, so nothing is sent, and the row says so.
    $r = Invoke-FsStep (New-FsPr '2026-12-12T10:29:00Z' '')
    Check ($script:busSent.Count -eq 0 -and $r.Rows[0].Detail -match 'No head commit id') "no head id: nothing sent, the row says so (got '$($r.Rows[0].Detail)')"
    # A missing, empty, corrupt or future-schema ledger reads as empty and is rewritten.
    foreach ($bad in @('', 'not json {', '{"schema":2,"sent":{}}', '{"schema":1,"sent":"x"}', '[1,2]')) {
        [IO.File]::WriteAllText($fsLedger, $bad)
        $null = Invoke-FsStep (New-FsPr '2026-12-12T11:29:00Z')
        $ok = $false; try { $ok = "$((Get-Content -Raw $fsLedger | ConvertFrom-Json).schema)" -eq '1' } catch { }
        Check ($script:busSent.Count -eq 1 -and $ok) "a ledger of '$bad' reads as empty and is rewritten"
    }
    Check (@(Get-ChildItem $fsDir -Filter '*.tmp').Count -eq 0) 'no temp file is left behind'
    $l = Read-FindingsLedger $fsLedger
    Check ($l.Count -eq 1 -and $l["77|$('a' * 40)|nudge"] -is [datetime]) 'the ledger reads back its entry and time'
    # Entries over 14 days old are dropped on save.
    Save-FindingsLedger $fsLedger @{ "1|$('d' * 40)|nudge" = $aNow.AddDays(-20); "2|$('e' * 40)|alert" = $aNow.AddDays(-1) } $aNow
    $l = Read-FindingsLedger $fsLedger
    Check ($l.Count -eq 1 -and $l.ContainsKey("2|$('e' * 40)|alert")) 'old ledger entries are dropped'
    # The pure function: a thread-text-free message, with numbers and the seat only.
    $acts = Get-FindingsStaleActions @(@{ Number = 5; Head = ('f' * 40); Age = 31 }) @{ 5 = 'docs' } @{}
    Check (@($acts.Sends).Count -eq 1 -and $acts.Sends[0].To -eq 'mailbot.docs' -and $acts.Sends[0].Key -eq "5|$('f' * 40)|nudge") 'a docs-owned PR nudges mailbot.docs'
    Check (@((Get-FindingsStaleActions @(@{ Number = 5; Head = ('f' * 40); Age = 30 }) @{ 5 = 'docs' } @{}).Sends).Count -eq 0) 'no nudge at exactly 30 min'
    # Who sends: the lead's plain live table sweep does; another seat, no seat, -Json, -Report, -NoAlerts, -NoBus,
    # -Out json or a stand-in gh don't, unless -Notify; -NoNotify and CI never (#2591 review).
    Check ((Test-FindingsNotify) -eq $true -and (Test-FindingsNotify -Seat 'mailbot.lead') -eq $true) "the lead's plain live table sweep sends"
    foreach ($off in @(@{ Seat = 'dev1' }, @{ Seat = 'mailbot.dev2' }, @{ Seat = '' }, @{ Seat = 'leader' }, @{ Json = $true }, @{ Report = $true }, @{ NoAlerts = $true }, @{ NoBus = $true }, @{ FakeGh = $true }, @{ Out = 'json' }, @{ NoNotify = $true }, @{ Ci = $true })) {
        Check ((Test-FindingsNotify @off) -eq $false) "no send with $($off.Keys) = $($off.Values)"
    }
    Check ((Test-FindingsNotify -Notify -Json $true) -eq $true -and (Test-FindingsNotify -Notify -Seat 'dev1') -eq $true -and (Test-FindingsNotify -Notify -Ci $true) -eq $false -and (Test-FindingsNotify -Notify -NoNotify) -eq $false) '-Notify sends in any mode but CI or -NoNotify'
} finally {
    ${function:Invoke-Bus} = $origInvokeBus
    Remove-Item -Recurse -Force $fsDir -ErrorAction SilentlyContinue
}

$qaRows = @([pscustomobject]@{ PR = 650; Waiting = 'QA' }, [pscustomobject]@{ PR = 651; Waiting = 'review' })
$td = @(Get-TunnelRows $qaRows @{ Down = $true; Since = [datetime]'2026-12-12T11:40:00Z' } $aNow)
Check ($td.Count -eq 1 -and $td[0].Flag -eq 'TUNNEL-DOWN' -and $td[0].Ref -eq '#650') "TUNNEL-DOWN names the PR waiting on QA (got $($td.Ref))"
Check (@(Get-TunnelRows $qaRows @{ Down = $true; Since = [datetime]'2026-12-12T11:55:00Z' } $aNow).Count -eq 0) 'TUNNEL-DOWN is absent when down for 5 min'
Check (@(Get-TunnelRows $qaRows @{ Down = $false; Since = $null } $aNow).Count -eq 0) 'TUNNEL-DOWN is absent when the tunnel is up'
Check (@(Get-TunnelRows $qaRows $null $aNow).Count -eq 0) 'TUNNEL-DOWN is skipped quietly with no status command'
Check (@(Get-TunnelRows @([pscustomobject]@{ PR = 651; Waiting = 'review' }) @{ Down = $true; Since = [datetime]'2026-12-12T10:00:00Z' } $aNow).Count -eq 0) 'TUNNEL-DOWN is absent with no PR waiting on QA'

# #2128: QUEUE BLOCKED reads auto-queue's note on the current head (Add-HeadNote, #871); #2129: STAGE-WAIT.
$sNow = [datetime]::Parse('2026-12-13T12:00:00Z').ToUniversalTime()
$qbHead = 'abc1234def5678abc1234def5678abc1234def56'
function Qb-Note([string] $Head = $qbHead, [string] $Reason = 'merge.ps1 refused it: the ci-ok check is not green on the head.', [string] $Type = 'Bot', [string] $Login = 'mailcrane-roadmap', [string] $At = '2026-12-13T11:30:00Z') {
    @{ createdAt = $At; author = @{ __typename = $Type; login = $Login }
        body = "**auto-queue:** cleared at $($Head.Substring(0, 7)), but not queued: $Reason It's tried again on every run; this note isn't repeated for this head (#871).`n`n<!-- auto-queue-note $Head -->" }
}
function Sw-Pr([int] $N, [object[]] $Comments = @(), [string[]] $Labels = @('fleet'), [bool] $Draft = $false, [bool] $Fork = $false, $Queue = $null) {
    @{ number = $N; isDraft = $Draft; isCrossRepository = $Fork; headRefOid = $qbHead; mergeQueueEntry = $Queue
        labels = @{ nodes = @($Labels | ForEach-Object { @{ name = $_ } }) }; comments = @{ nodes = @($Comments) } }
}
function Sw-Data([object[]] $Prs) { @{ data = @{ repository = @{ pullRequests = @{ nodes = @($Prs) } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json }
function Sw-Row([int] $N, [string] $Waiting, [bool] $Cleared = $false, $ClearedAt = $null, $GreenAt = $null, $ReadyAt = $null, [string] $ReadySource = 'ready', $PushedAt = $null, $FindingsAt = $null, [string] $Flags = '', $ReviewAnsweredAt = $null) {
    [pscustomobject]@{ PR = $N; Waiting = $Waiting; Cleared = $Cleared; ClearedAt = $ClearedAt; GreenAt = $GreenAt; ReadyAt = $ReadyAt
        ReadySource = $ReadySource; PushedAt = $PushedAt; FindingsAt = $FindingsAt; Flags = $Flags; ReviewAnsweredAt = $ReviewAnsweredAt }
}
$minAgo = { param([int] $Min) $sNow.AddMinutes(-$Min) }

# QUEUE BLOCKED: the note's reason and the owner, for a cleared head not queued.
$qbData = Sw-Data @((Sw-Pr 2201 @(Qb-Note)), (Sw-Pr 2202 @(Qb-Note -Head 'fff1234def5678abc1234def5678abc1234def56')),
    (Sw-Pr 2203 @(Qb-Note -Type 'User' -Login 'stranger')), (Sw-Pr 2204 @(Qb-Note) -Queue @{ state = 'QUEUED' }),
    (Sw-Pr 2205), (Sw-Pr 2206 @(Qb-Note -Type 'User' -Login 'fleet-account')), (Sw-Pr 2207 @(Qb-Note) -Labels @('fleet', 'hold')),
    (Sw-Pr 2208 @(Qb-Note -Reason 'merge.ps1 refused it: @someone | pipes')), (Sw-Pr 2209 @(Qb-Note)), (Sw-Pr 2210 @(Qb-Note -At '2026-12-13T11:51:00Z')))
$qbRows = @((Sw-Row 2201 'owner' $true), (Sw-Row 2202 'owner' $true), (Sw-Row 2203 'owner' $true), (Sw-Row 2204 'queue' $true),
    (Sw-Row 2205 'owner' $true), (Sw-Row 2206 'owner' $true), (Sw-Row 2207 'owner' $true), (Sw-Row 2208 'lead' $true),
    (Sw-Row 2209 'QA' $true), (Sw-Row 2210 'lead' $true))
$qb = @(Get-QueueBlockedRows $qbData $qbRows $sNow @{ 2201 = 'dev2' } 'fleet-account')
function QbRow([int] $N) { $qb | Where-Object { $_.Ref -eq "#$N" } }
Check ((QbRow 2201).Flag -eq 'QUEUE BLOCKED' -and (QbRow 2201).Detail -match 'the ci-ok check is not green on the head\.' -and (QbRow 2201).Detail -match 'Owner: mailbot\.dev2' -and (QbRow 2201).Detail -match '30 min after' -and (QbRow 2201).Detail -match 'cleared at abc1234') "QUEUE BLOCKED names the note's reason, the owner and the age (got '$((QbRow 2201).Detail)')"
Check (-not (QbRow 2202)) 'QUEUE BLOCKED: a note on an older head is not the current head''s'
Check (-not (QbRow 2203)) 'QUEUE BLOCKED: a note from someone else (not an app or the fleet account) is ignored (rule 96)'
Check (-not (QbRow 2204)) 'QUEUE BLOCKED: a queued PR has no row'
Check (-not (QbRow 2205)) 'QUEUE BLOCKED: no note, no row'
Check ((QbRow 2206) -and (QbRow 2206).Detail -match 'Owner: lead') "QUEUE BLOCKED: the fleet account's note counts; no seat means lead (got '$((QbRow 2206).Detail)')"
Check (-not (QbRow 2207)) 'QUEUE BLOCKED: a held PR has no row'
Check ((QbRow 2208).Detail -notmatch '@' -and (QbRow 2208).Detail -notmatch '\|') "QUEUE BLOCKED: the reason loses @ and | (got '$((QbRow 2208).Detail)')"
Check (-not (QbRow 2209)) 'QUEUE BLOCKED: a head waiting on QA (refused for that) has no row'
Check (-not (QbRow 2210)) 'QUEUE BLOCKED: none 9 min after the note (auto-queue tries again first)'
Check ($qb.Count -eq 3) "QUEUE BLOCKED: three rows (got $($qb.Count))"

# STAGE-WAIT review: 90 min ready with no review; 89 min none; from the later of ready and green.
$swData = Sw-Data @(2211..2240 | ForEach-Object { Sw-Pr $_ })
$sw = { param($Rows, $Existing = @(), $Seat = @{}) @(Get-StageWaitRows $swData $Rows $sNow $Seat $Existing) }
$swr = @(& $sw @((Sw-Row 2211 'review' -ReadyAt (& $minAgo 90) -GreenAt (& $minAgo 95))))
Check ($swr.Count -eq 1 -and $swr[0].Flag -eq 'STAGE-WAIT' -and $swr[0].Detail -match '^review: waiting 90 min' -and $swr[0].Detail -match 'Owner: mailbot\.review') "STAGE-WAIT review at 90 min (got '$($swr.Detail)')"
Check ((& $sw @((Sw-Row 2211 'review' -ReadyAt (& $minAgo 89) -GreenAt (& $minAgo 95)))).Count -eq 0) 'STAGE-WAIT review: none at 89 min'
Check ((& $sw @((Sw-Row 2211 'review' -ReadyAt (& $minAgo 120) -GreenAt (& $minAgo 89)))).Count -eq 0) 'STAGE-WAIT review counts from the later green ci-ok'
$swr = @(& $sw @((Sw-Row 2212 'review' -ReadyAt (& $minAgo 100) -ReadySource 'opened')))
Check ((& $sw @((Sw-Row 2219 'review' -ReadyAt (& $minAgo 200) -ReviewAnsweredAt (& $minAgo 10)))).Count -eq 0) 'STAGE-WAIT review counts from findings answered without a push'
$ans = @(& $sw @((Sw-Row 2219 'review' -ReadyAt (& $minAgo 200) -ReviewAnsweredAt (& $minAgo 95))))
Check ($ans.Count -eq 1 -and $ans[0].Detail -match '^review: waiting 95 min since its findings were answered') "STAGE-WAIT review says it counts from the answer (got '$($ans.Detail)')"
Check ($swr.Count -eq 1 -and $swr[0].Detail -match '\(since opened\)') "STAGE-WAIT review says when it counts from opening (got '$($swr.Detail)')"

# queue: cleared 60 min and not queued; the owner from Waiting.
$swr = @(& $sw @((Sw-Row 2213 'owner' $true -ClearedAt (& $minAgo 60))) @() @{ 2213 = 'dev3' })
Check ($swr.Count -eq 1 -and $swr[0].Detail -match '^queue: cleared 60 min' -and $swr[0].Detail -match 'Owner: mailbot\.dev3') "STAGE-WAIT queue at 60 min names the dev seat (got '$($swr.Detail)')"
Check ((& $sw @((Sw-Row 2213 'owner' $true -ClearedAt (& $minAgo 59)))).Count -eq 0) 'STAGE-WAIT queue: none at 59 min'
Check ((& $sw @((Sw-Row 2214 'lead' $true -ClearedAt (& $minAgo 61)))).Detail -match 'Owner: lead \(auto-queue\)') 'STAGE-WAIT queue waiting on lead names auto-queue'
Check ((& $sw @((Sw-Row 2215 'CI' $true -ClearedAt (& $minAgo 61)))).Detail -match 'Owner: ci;') 'STAGE-WAIT queue waiting on CI names ci'
Check ((& $sw @((Sw-Row 2213 'owner' $true -ClearedAt (& $minAgo 70) -Flags 'UNQUEUED (70 min)'))).Count -eq 0) 'STAGE-WAIT queue: none where UNQUEUED already names the PR'
$qbExisting = @([pscustomobject]@{ Flag = 'QUEUE BLOCKED'; Ref = '#2213'; Detail = 'x' })
Check ((& $sw @((Sw-Row 2213 'owner' $true -ClearedAt (& $minAgo 70))) $qbExisting).Count -eq 0) 'STAGE-WAIT queue: none where QUEUE BLOCKED already names the PR'
Check ((& $sw @((Sw-Row 2216 'queue' $true -ClearedAt (& $minAgo 200)))).Count -eq 0) 'STAGE-WAIT: a queued PR has none'

# push: findings 120 min old with no push since; none at 119; none for findings older than the push.
$swr = @(& $sw @((Sw-Row 2217 'owner (findings)' -FindingsAt (& $minAgo 120) -PushedAt (& $minAgo 200))) @() @{ 2217 = 'dev1' })
Check ($swr.Count -eq 1 -and $swr[0].Detail -match "^push: review's findings 120 min" -and $swr[0].Detail -match 'Owner: mailbot\.dev1') "STAGE-WAIT push at 120 min (got '$($swr.Detail)')"
Check ((& $sw @((Sw-Row 2217 'owner (findings)' -FindingsAt (& $minAgo 119) -PushedAt (& $minAgo 200)))).Count -eq 0) 'STAGE-WAIT push: none at 119 min'
Check ((& $sw @((Sw-Row 2218 'owner (QA findings)' -FindingsAt (& $minAgo 130)))).Detail -match "QA's findings") 'STAGE-WAIT push covers QA findings'
Check ((& $sw @((Sw-Row 2217 'owner (findings)' -FindingsAt (& $minAgo 130) -PushedAt (& $minAgo 120)))).Count -eq 0) 'STAGE-WAIT push: none when the head was pushed after the findings'
$fsExisting = @([pscustomobject]@{ Flag = 'FINDINGS-STALE'; Ref = '#2217'; Detail = 'x' })
$fsReview = @([pscustomobject]@{ Flag = 'FINDINGS-STALE'; Ref = '#2211'; Detail = 'x' })
Check ((& $sw @((Sw-Row 2211 'review' -ReadyAt (& $minAgo 300))) $fsReview).Count -eq 0) 'STAGE-WAIT review: none where FINDINGS-STALE already names the PR'
Check (@(& $sw @((Sw-Row 2211 'review' -ReadyAt (& $minAgo 300) -ReviewAnsweredAt (& $minAgo 95))) $fsReview).Count -eq 1) 'STAGE-WAIT review: kept beside FINDINGS-STALE when the findings were answered without a push'
Check ((& $sw @((Sw-Row 2217 'owner (findings)' -FindingsAt (& $minAgo 300))) $fsExisting).Count -eq 0) 'STAGE-WAIT push: none where FINDINGS-STALE already names the PR'

# Parked, forks and non-fleet PRs have none; a time in the future has none.
$parked = Sw-Data @((Sw-Pr 2221 -Draft $true), (Sw-Pr 2222 -Labels @('fleet', 'wip')), (Sw-Pr 2223 -Fork $true), (Sw-Pr 2224 -Labels @()), (Sw-Pr 2225))
$parkedRows = @(Get-StageWaitRows $parked @((Sw-Row 2221 'review' -ReadyAt (& $minAgo 300)), (Sw-Row 2222 'review' -ReadyAt (& $minAgo 300)),
        (Sw-Row 2223 'review' -ReadyAt (& $minAgo 300)), (Sw-Row 2224 'review' -ReadyAt (& $minAgo 300)), (Sw-Row 2225 'review' -ReadyAt $sNow.AddMinutes(30))) $sNow @{})
Check ($parkedRows.Count -eq 0) "STAGE-WAIT: none for a draft, wip, fork, non-fleet PR or a future time (got $($parkedRows.Ref -join ', '))"

# Through Get-SweepRows: the hidden times STAGE-WAIT reads.
$swPr = New-Pr 2230 -Pushed '2026-11-28T17:00:00Z' -Timeline @(@{ __typename = 'ReadyForReviewEvent'; createdAt = '2026-11-28T17:10:00Z' })
$swPr.createdAt = '2026-11-28T16:00:00Z'
$swRow = (Find-Rows @($swPr)).Rows | Where-Object { $_.PR -eq 2230 }
Check ($swRow.ReadySource -eq 'ready' -and ([datetime]$swRow.ReadyAt).ToUniversalTime() -eq [datetime]::Parse('2026-11-28T17:10:00Z').ToUniversalTime()) "Get-SweepRows keeps the ReadyForReviewEvent time (got $($swRow.ReadyAt) $($swRow.ReadySource))"
$swPr2 = New-Pr 2231; $swPr2.createdAt = '2026-11-28T16:00:00Z'
$swRow2 = (Find-Rows @($swPr2)).Rows | Where-Object { $_.PR -eq 2231 }
Check ($swRow2.ReadySource -eq 'opened') "Get-SweepRows falls back to the opening time (got $($swRow2.ReadySource))"
$fRow = (Find-Rows @((New-Pr 2232 -Head $oldHead)) $onOld).Rows | Where-Object { $_.PR -eq 2232 }
$aRow = (Find-Rows @((New-Pr 2233)) { param($pr) @{ AnsweredAt = [datetime]'2026-11-28T19:20:00Z' } }).Rows | Where-Object { $_.PR -eq 2233 }
Check ($aRow.Waiting -eq 'review' -and ([datetime]$aRow.ReviewAnsweredAt).ToUniversalTime() -eq [datetime]::Parse('2026-11-28T19:20:00Z').ToUniversalTime()) "Get-SweepRows: review's findings answered without a push are review's turn, from the answer (got $($aRow.Waiting) $($aRow.ReviewAnsweredAt))"
Check ($fRow.Waiting -eq 'owner (findings)' -and ([datetime]$fRow.FindingsAt).ToUniversalTime() -eq [datetime]::Parse('2026-11-28T19:05:00Z').ToUniversalTime()) "Get-SweepRows keeps the findings time (got $($fRow.FindingsAt))"

# End to end: a fixture sweep prints both rows and fails, and -Out json has them in alerts; the cleared PR
# QUEUE BLOCKED names gets no STAGE-WAIT queue row as well.
$swDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-stage-$PID"
New-Item -ItemType Directory -Force $swDir | Out-Null
try {
    $swFix = Join-Path $swDir 'prs.json'
    $blocked = New-Pr 2240 -Cleared $true -ClearedAt '2026-11-28T19:05:00Z' -Comments @(Qb-Note -Head $head -At '2026-11-28T19:10:00Z')
    $waitingReview = New-Pr 2241 -Pushed '2026-11-28T19:00:00Z'
    @{ data = @{ repository = @{ pullRequests = @{ nodes = @($blocked, $waitingReview) } } } } | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $swFix -Encoding utf8
    $swJson = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $swFix -Out json -Now '2026-11-28T21:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory -NoDisk 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $swTable = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $swFix -Now '2026-11-28T21:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory -NoDisk 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $swExit = $LASTEXITCODE
    Check ($swTable -match 'QUEUE BLOCKED' -and $swTable -match 'STAGE-WAIT') "the table prints both rows: $swTable"
    $swAlerts = @(($swJson | ConvertFrom-Json).alerts)
    Check (@($swAlerts | Where-Object { $_.Flag -eq 'QUEUE BLOCKED' -and $_.Ref -eq '#2240' }).Count -eq 1) "the sweep's json has the QUEUE BLOCKED row: $swJson"
    Check (@($swAlerts | Where-Object { $_.Flag -eq 'STAGE-WAIT' -and $_.Ref -eq '#2241' -and $_.Detail -match '^review: waiting 120 min' }).Count -eq 1) "the sweep's json has the STAGE-WAIT review row: $swJson"
    Check (@($swAlerts | Where-Object { $_.Ref -eq '#2240' }).Count -eq 1) 'one row for the blocked PR, not a STAGE-WAIT queue row too'
    Check ($swExit -eq 1) "the rows fail the sweep (exit $swExit)"
} finally { Remove-Item -Recurse -Force -LiteralPath $swDir -ErrorAction SilentlyContinue }

# #2066: the MEMORY LOW row's daemon count and advice.
$gp = @([pscustomobject]@{ ProcessId = 1; CommandLine = 'java org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.9'; WorkingSetSize = 512MB },
    [pscustomobject]@{ ProcessId = 2; CommandLine = 'java -jar other.jar'; WorkingSetSize = 900MB })
$gd = @(Get-GradleDaemons $gp)
Check ($gd.Count -eq 1 -and $gd[0].Id -eq 1 -and $gd[0].MB -eq 512) 'Get-GradleDaemons keeps only GradleDaemon processes, with their MB'
Check ($null -eq (Get-GradleDaemons $null)) 'Get-GradleDaemons gives $null when the list was not read'
Check (@(Get-GradleDaemons @()).Count -eq 0) 'Get-GradleDaemons gives none for an empty list'
Check ($null -eq (Get-GradleDaemons @([pscustomobject]@{ ProcessId = 3; CommandLine = $null; WorkingSetSize = 1MB }))) 'Get-GradleDaemons gives unknown when a process command line could not be read'
Check ($null -eq (Get-MemoryRow 3000 2048 2560 @('a 1 10 MB') @())) 'Get-MemoryRow gives no row above 2.5 GB'
$mr = Get-MemoryRow 2400 2048 2560 @('a 1 10 MB') @()
Check ($mr -match 'under 2560' -and $mr -match 'no Gradle daemon is running' -and $mr -notmatch 'gradlew --stop' -and $mr -match 'a 1 10 MB') 'Get-MemoryRow with no daemon does not suggest gradlew --stop'
$mr = Get-MemoryRow 2400 2048 2560 @('a 1 10 MB') $null
Check ($mr -match 'gradlew --stop' -and $mr -match 'could not be counted') 'Get-MemoryRow with unreadable daemons still suggests gradlew --stop'
Check ((Get-MemoryRow 1000 2048 2560 @() $gd) -match 'under 2048.*gradlew --stop.*hold heavy jobs') 'Get-MemoryRow under 2 GB says both'
$tState = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-tunnel-$PID.json"
try {
    $first = Update-TunnelState $tState $true $aNow
    $later = Update-TunnelState $tState $true $aNow.AddMinutes(20)
    Check ($first -eq $aNow -and $later -eq $aNow) 'the tunnel state keeps the time it first went down'
    $newOutage = Update-TunnelState $tState $true $aNow.AddHours(8)
    Check ($newOutage -eq $aNow.AddHours(8)) 'a gap of hours between sweeps starts a new outage, not the old time'
    $null = Update-TunnelState $tState $false $aNow.AddMinutes(30)
    Check (-not (Test-Path $tState)) 'the tunnel state is cleared when the tunnel is up'
} finally { Remove-Item -Force -LiteralPath $tState -ErrorAction SilentlyContinue }
Check (-not (Test-EmuHasStatus (Join-Path $PSScriptRoot 'emu.ps1'))) 'emu.ps1 has no top-level status command yet (TUNNEL-DOWN stays skipped)'
$fakeEmu = Join-Path ([IO.Path]::GetTempPath()) "fake-emu-$PID.ps1"
try {
    Set-Content -LiteralPath $fakeEmu -Value "param(`n    [Parameter(Mandatory, Position = 0)] [ValidateSet('install', 'status')] [string] `$Verb`n)"
    Check (Test-EmuHasStatus $fakeEmu) 'an emu.ps1 whose verbs include status is detected'
} finally { Remove-Item -Force -LiteralPath $fakeEmu -ErrorAction SilentlyContinue }

# #2640: GAP and REPORT DUE when the machine was unavailable between two live sweeps.
$gNow = [datetime]::Parse('2026-12-21T15:19:00Z').ToUniversalTime()
Check (@(Get-GapRows $null $gNow).Count -eq 0) 'no previous sweep: no GAP row'
$g = @(Get-GapRows $gNow.AddHours(-3) $gNow)
Check ($g.Count -eq 1 -and $g[0].Flag -eq 'GAP' -and $g[0].Detail -match 'no sweep for 180 min \(3\.0 h\) since 2026-12-21 12:19') "3 h back gives a GAP row: $($g | Out-String)"
Check (@(Get-GapRows $gNow.AddMinutes(-10) $gNow).Count -eq 0) '10 minutes back: no row'
Check (@(Get-GapRows $gNow.AddMinutes(-60) $gNow).Count -eq 0) 'exactly 60 minutes: no row'
Check (@(Get-GapRows $gNow.AddMinutes(-61) $gNow).Count -eq 1) '61 minutes: a GAP row'
Check (@(Get-GapRows $gNow.AddHours(1) $gNow).Count -eq 0) 'a previous time in the future gives no row'
$inc = @(Get-GapRows ([datetime]::Parse('2026-12-20T21:03:00Z').ToUniversalTime()) $gNow)
Check ($inc.Count -eq 2 -and $inc[0].Detail -match '\(18\.3 h\) since 2026-12-20 21:03' -and $inc[1].Flag -eq 'REPORT DUE' -and $inc[1].Detail -match 'pr-sweep\.ps1 -Report -Edition daily') "the incident gap gives GAP and REPORT DUE: $($inc | Out-String)"
$d8 = [datetime]::Parse('2026-12-21T08:00:00Z').ToUniversalTime()
Check (@(Get-GapRows $d8 $d8.AddHours(3)).Count -eq 1) 'a 3 h gap from 08:00 to 11:00 has no REPORT DUE'
$d7 = [datetime]::Parse('2026-12-21T07:00:00Z').ToUniversalTime()
Check (@(Get-GapRows $d7 $d7.AddHours(3) | Where-Object Flag -eq 'REPORT DUE').Count -eq 0) 'a gap starting exactly at 07:00 does not include it (open at the start)'
$d6 = $d7.AddHours(-3)
Check (@(Get-GapRows $d6 $d7 | Where-Object Flag -eq 'REPORT DUE').Count -eq 1) 'a gap ending exactly at 07:00 includes it (closed at the end)'
$multi = @(Get-GapRows $d8 $d8.AddDays(3) | Where-Object Flag -eq 'REPORT DUE')
Check ($multi.Count -eq 1 -and $multi[0].Detail -match '3 missed') 'several days still give one REPORT DUE row, with the count'
$gFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-gap-$PID\sub\last.json"
try {
    Check ($null -eq (Update-SweepGapState $gFile $gNow)) 'no state file: no previous time (the directory is created)'
    Check ((Update-SweepGapState $gFile $gNow.AddHours(3)) -eq $gNow) 'the state file keeps the time of the last sweep'
    Check ((Update-SweepGapState $gFile $gNow.AddHours(4)) -eq $gNow.AddHours(3)) 'the state file is written on every sweep'
    Check ($null -eq (Update-SweepGapState $gFile $gNow)) 'a state file from the future gives no previous time'
    Set-Content -LiteralPath $gFile -Value 'not json {'
    Check ($null -eq (Update-SweepGapState $gFile $gNow)) 'a corrupt state file gives no previous time and no error'
    Set-Content -LiteralPath $gFile -Value ''
    Check ($null -eq (Update-SweepGapState $gFile $gNow)) 'an empty state file gives no previous time and no error'
    Check ($null -eq (Update-SweepGapState (Join-Path ([IO.Path]::GetTempPath()) 'no:such*dir\x.json') $gNow)) 'an unwritable path gives no error'
} finally { Remove-Item -Recurse -Force -LiteralPath (Split-Path (Split-Path $gFile)) -ErrorAction SilentlyContinue }
# Two seats sweep after the same gap: each has its own state file, so both see the rows.
$sd = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-seats-$PID"
try {
    $fa = Get-SweepGapStatePath $sd 'lead'; $fb = Get-SweepGapStatePath $sd 'dev1'
    Check ($fa -ne $fb -and (Get-SweepGapStatePath $sd '') -notmatch 'last-run-') 'each seat has its own gap file; no seat gives the per-user one'
    $null = Update-SweepGapState $fa $gNow.AddHours(-5); $null = Update-SweepGapState $fb $gNow.AddHours(-5)
    $pa = Update-SweepGapState $fa $gNow
    $pb = Update-SweepGapState $fb $gNow
    Check (@(Get-GapRows $pa $gNow).Count -eq 1 -and @(Get-GapRows $pb $gNow).Count -eq 1) 'two seats sweeping after a gap both see the GAP row'
    Check (@(Get-GapRows (Update-SweepGapState $fa $gNow.AddMinutes(10)) $gNow.AddMinutes(10)).Count -eq 0) 'the next sweep of a seat has no gap'
} finally { Remove-Item -Recurse -Force -LiteralPath $sd -ErrorAction SilentlyContinue }
$gapDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-gapfix-$PID"
New-Item -ItemType Directory -Force $gapDir | Out-Null
try {
    $gapFix = Join-Path $gapDir 'prs.json'
    @{ data = @{ repository = @{ pullRequests = @{ nodes = @() } } }
        alertInputs = @{ nightlyRuns = @(); openIssues = @(); tunnel = @{ down = $false }; lastSweep = '2026-12-20T21:03:00Z' } } |
        ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $gapFix -Encoding utf8
    $gapOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $gapFix -Now '2026-12-21T15:19:00Z' -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($gapOut -match 'no sweep for 1096 min \(18\.3 h\)' -and $gapOut -match 'REPORT DUE' -and $LASTEXITCODE -eq 1) "the sweep prints GAP and REPORT DUE and fails: $gapOut"
} finally { Remove-Item -Recurse -Force -LiteralPath $gapDir -ErrorAction SilentlyContinue }

# #1464: MAIN PUSH FAILED and SEAT-BLOCKED.
$mpFail = @{ databaseId = 21; status = 'completed'; conclusion = 'cancelled'; url = 'https://github.com/o/n/actions/runs/21'; createdAt = '2026-12-12T10:00:00Z'; headSha = '0123456789abcdef0123456789abcdef01234567' }
$mpOk = @{ databaseId = 20; status = 'completed'; conclusion = 'success'; url = 'https://github.com/o/n/actions/runs/20'; createdAt = '2026-12-12T09:00:00Z'; headSha = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' }
$mp = @(Get-MainPushRows @($mpOk, $mpFail) @('changes'))
Check ($mp.Count -eq 1 -and $mp[0].Flag -eq 'MAIN PUSH FAILED' -and $mp[0].Detail -match '0123456' -and $mp[0].Detail -match 'runs/21' -and $mp[0].Detail -match 'cancelled' -and $mp[0].Detail -match 'failing job: changes') "MAIN PUSH FAILED names the sha, the run and the failed job (got $($mp.Detail))"
foreach ($c in 'failure', 'timed_out') {
    $one = @(Get-MainPushRows @(@{ databaseId = 22; status = 'completed'; conclusion = $c; url = 'u'; createdAt = '2026-12-12T10:00:00Z'; headSha = 'bbbbbbbbbbbb' }) @('rust'))
    Check ($one.Count -eq 1) "MAIN PUSH FAILED fires for a $c run"
}
Check (@(Get-MainPushRows @($mpFail, @{ databaseId = 23; status = 'completed'; conclusion = 'success'; url = 'u'; createdAt = '2026-12-12T11:00:00Z'; headSha = 'c' }) @()).Count -eq 0) 'MAIN PUSH FAILED is absent when the newest completed push run succeeded'
Check (@(Get-MainPushRows @(@{ databaseId = 24; status = 'in_progress'; conclusion = ''; url = 'u'; createdAt = '2026-12-12T11:00:00Z'; headSha = 'c' }, $mpOk) @()).Count -eq 0) 'MAIN PUSH FAILED judges the newest completed run, not one still running'
Check (@(Get-MainPushRows @() @()).Count -eq 0) 'MAIN PUSH FAILED is absent with no push runs'
$mu = @(Get-MainPushRows $null $null)
Check ($mu.Count -eq 1 -and $mu[0].Detail -match '^unknown') 'MAIN PUSH FAILED is an unknown row when gh failed'
$mj = @(Get-MainPushRows @($mpFail) $null)
Check ($mj.Count -eq 1 -and $mj[0].Detail -match 'failing job unknown') 'MAIN PUSH FAILED still shows when only the job read failed'
$mh = @(Get-MainPushRows @($mpFail) @('a|b @x'))
Check ($mh[0].Detail -notmatch '[|@]') 'MAIN PUSH FAILED makes a job name safe for the table'

# SEAT-BLOCKED: the decision.
$sbTasks = @([pscustomobject]@{ Seat = 'dev1'; Item = '#950' })
function New-SeatLog($Min, $Tool = 'Bash') { @{ dev1 = [pscustomobject]@{ Found = $true; Modified = $aNow.AddMinutes(-$Min); Pending = $Tool; Unreadable = $false } } }
$sb = @(Get-SeatBlockedRows $sbTasks (New-SeatLog 21) $aNow)
Check ($sb.Count -eq 1 -and $sb[0].Flag -eq 'SEAT-BLOCKED' -and $sb[0].Ref -eq 'mailbot.dev1' -and $sb[0].Detail -match 'Bash' -and $sb[0].Detail -match '21 min' -and $sb[0].Detail -match '#950') "SEAT-BLOCKED names the seat, the tool, the age and the task (got $($sb.Detail))"
Check (@(Get-SeatBlockedRows $sbTasks (New-SeatLog 20) $aNow).Count -eq 0) 'SEAT-BLOCKED is absent at exactly 20 minutes'
Check (@(Get-SeatBlockedRows $sbTasks (New-SeatLog 300 '') $aNow).Count -eq 0) 'SEAT-BLOCKED is absent when the last line is not a pending tool call'
Check (@(Get-SeatBlockedRows $sbTasks (New-SeatLog 300 'Agent') $aNow).Count -eq 0)
Check (@(Get-SeatBlockedRows $sbTasks (New-SeatLog 300 'Agent,Task') $aNow).Count -eq 0) 'SEAT-BLOCKED leaves out a batch of only Agent and Task calls'
$sbb = @(Get-SeatBlockedRows $sbTasks (New-SeatLog 300 'Bash,Agent') $aNow)
Check ($sbb.Count -eq 1 -and $sbb[0].Detail -match 'Bash call') 'SEAT-BLOCKED counts a Bash call waiting beside an Agent call in one batch' 'SEAT-BLOCKED leaves out a pending Agent call (a sub-agent is running)'
Check (@(Get-SeatBlockedRows $sbTasks (New-SeatLog -30) $aNow).Count -eq 0) 'SEAT-BLOCKED is absent for a log dated in the future (clock skew)'
# #2521: a seat whose pending calls are only Agent/Task is judged by its newest sub-agent transcript.
function New-AgentSeatLog($MainMin, $Sub) { @{ dev1 = [pscustomobject]@{ Found = $true; Modified = $aNow.AddMinutes(-$MainMin); Pending = 'Agent'; Unreadable = $false; Sub = $Sub } } }
function New-SubState($Min, $Tool = 'Bash', $Unreadable = $false) { [pscustomobject]@{ SubModified = $aNow.AddMinutes(-$Min); SubPending = $Tool; Unreadable = $Unreadable } }
$sg = @(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 40 (New-SubState 21)) $aNow)
Check ($sg.Count -eq 1 -and $sg[0].Flag -eq 'SEAT-BLOCKED' -and $sg[0].Detail -match 'sub-agent' -and $sg[0].Detail -match 'Bash' -and $sg[0].Detail -match '21 min' -and $sg[0].Ref -match 'dev1') "SEAT-BLOCKED flags a quiet sub-agent with a pending Bash call behind an Agent call (got $($sg | ConvertTo-Json -Compress))"
Check (@(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 40 (New-SubState 5)) $aNow).Count -eq 0) 'SEAT-BLOCKED is absent when the sub-agent wrote 5 minutes ago'
Check (@(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 40 (New-SubState 20)) $aNow).Count -eq 0) 'SEAT-BLOCKED is absent for a sub-agent quiet exactly 20 minutes'
Check (@(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 90 (New-SubState 300 '')) $aNow).Count -eq 0) 'SEAT-BLOCKED is absent when the sub-agent log ends with a result or text'
Check (@(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 30 $null) $aNow).Count -eq 0) 'SEAT-BLOCKED is absent for an Agent call with no sub-agent transcript, under the 60-minute cap'
$sc = @(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 61 $null) $aNow)
Check ($sc.Count -eq 1 -and $sc[0].Detail -match '^unknown' -and $sc[0].Detail -match 'no sub-agent transcript') 'SEAT-BLOCKED is an unknown row for an Agent call pending over 60 minutes with no transcript'
$sw = @(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 40 (New-SubState 300 '' $true)) $aNow)
Check ($sw.Count -eq 1 -and $sw[0].Detail -match '^unknown' -and $sw[0].Detail -match 'sub-agent') 'SEAT-BLOCKED is an unknown row for an unreadable sub-agent transcript'
Check (@(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 40 (New-SubState 2 '' $true)) $aNow).Count -eq 0) 'SEAT-BLOCKED waits for an unreadable sub-agent transcript written 2 minutes ago (it is being written)'
Check (@(Get-SeatBlockedRows $sbTasks (New-AgentSeatLog 90 (New-SubState 300 'Agent,Task')) $aNow).Count -eq 0) 'SEAT-BLOCKED leaves out a sub-agent whose pending call is a nested Agent'
$sa = New-AgentSeatLog 5 $null; $sa.dev1 | Add-Member AgentCallAt $aNow.AddMinutes(-90)
Check (@(Get-SeatBlockedRows $sbTasks $sa $aNow).Count -eq 1) 'SEAT-BLOCKED measures the 60-minute cap from the Agent call, not the log mtime'
Check (@(Get-SeatBlockedRows @() (New-SeatLog 300) $aNow).Count -eq 0) 'SEAT-BLOCKED is absent for a seat with no in-progress task'
$su = @(Get-SeatBlockedRows $sbTasks @{} $aNow)
Check ($su.Count -eq 1 -and $su[0].Detail -match '^unknown: no readable session log for dev1') 'SEAT-BLOCKED says so when the log is not found, and does not guess'
$sx = @(Get-SeatBlockedRows $sbTasks @{ dev1 = [pscustomobject]@{ Found = $true; Modified = $aNow.AddMinutes(-90); Pending = ''; Unreadable = $true } } $aNow)
Check ($sx.Count -eq 1 -and $sx[0].Detail -match '^unknown') 'SEAT-BLOCKED says unknown for a log whose end is unreadable'

# The board: only running seats with an item In progress (qa: also QA).
function New-BoardItem($N, $Seat, $Status) { @{ content = @{ number = $N; state = 'OPEN' }; fieldValues = @{ nodes = @(@{ field = @{ name = 'Seat' }; name = $Seat }, @{ field = @{ name = 'Status' }; name = $Status }) } } }
$sbData = @{ data = @{ organization = @{ projectV2 = @{ items = @{ nodes = @(
                        (New-BoardItem 950 'dev1' 'In progress'), (New-BoardItem 951 'dev1' 'In progress'), (New-BoardItem 952 'review' 'In review'),
                        (New-BoardItem 953 'qa' 'QA'), (New-BoardItem 954 'lead' 'In progress'), (New-BoardItem 955 'dev2' 'In progress')) } } } } }
$bt = @(Get-InProgressSeatTasks ([pscustomobject]$sbData | ConvertTo-Json -Depth 12 | ConvertFrom-Json) @('dev1', 'review', 'qa'))
Check (($bt | ForEach-Object { "$($_.Seat) $($_.Item)" }) -join ';' -eq 'dev1 #950 (+1 more);qa #953') "in-progress tasks: running seats only, In progress (qa: QA too), not In review (got $(($bt | ForEach-Object { "$($_.Seat) $($_.Item)" }) -join ';'))"

# Reading a real-shaped transcript: the end is bookkeeping, the last conversation line decides, the tail only is read.
$slDir = Join-Path ([IO.Path]::GetTempPath()) "seat-log-$PID"
$slProj = Join-Path $slDir 'C--x-mailcrane--worktrees-dev1'
New-Item -ItemType Directory -Force $slProj | Out-Null
try {
    $title = '{"type":"custom-title","customTitle":"mailbot.dev1","sessionId":"s"}'
    $toolUse = '{"type":"assistant","message":{"content":[{"type":"text","text":"x"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}'
    $result = '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}'
    $side = '{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"tool_use","id":"t9","name":"Read","input":{}}]}}'
    $book = '{"type":"last-prompt","leafUuid":"u","sessionId":"s"}'
    $filler = '{"type":"user","message":{"content":"' + ('z' * 1000) + '"}}'
    $f1 = Join-Path $slProj 'a.jsonl'
    # Pending: a huge head (over the tail window) and a result-less tool call, then bookkeeping and a sub-agent line.
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value (@($title) + @(1..700 | ForEach-Object { $filler }) + @($result, $toolUse, $side, $book, $title))
    (Get-Item $f1).LastWriteTimeUtc = $aNow.AddMinutes(-45)
    $st = Read-SeatLogState $slDir 'dev1'
    Check ($st.Found -and $st.Pending -eq 'Bash' -and [Math]::Abs(($st.Modified - $aNow.AddMinutes(-45)).TotalSeconds) -lt 2) "Read-SeatLogState finds the pending Bash call behind bookkeeping and a sidechain line (got $($st | ConvertTo-Json -Compress))"
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $toolUse, $result, $book)
    Check ((Read-SeatLogState $slDir 'dev1').Pending -eq '') 'Read-SeatLogState: a tool call followed by its result is not pending'
    # Keys differing only in case parse (the 5.1 ConvertFrom-Json throws): the result line decides, so nothing is pending.
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $toolUse, '{"type":"user","message":{"content":[{"Id":1,"id":2}]}}', $book)
    Check ((Read-SeatLogState $slDir 'dev1').Pending -eq '') 'Read-SeatLogState reads a result line with keys that differ only in case'
    # A nested "type":"user" inside a progress record is not a conversation line.
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $toolUse, '{"type":"progress","data":{"message":{"type":"user"}}}', $book)
    $pg = Read-SeatLogState $slDir 'dev1'
    Check ($pg.Pending -eq 'Bash' -and -not $pg.Unreadable) "Read-SeatLogState skips a progress record that holds a nested type (got $($pg | ConvertTo-Json -Compress))"
    # A parallel batch: one assistant record per call, the results after the last. An earlier call still waits.
    $agentUse = '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Agent","input":{}}]}}'
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $result, $toolUse, $agentUse, $book)
    Check (((Read-SeatLogState $slDir 'dev1').Pending -split ',' | Sort-Object) -join ',' -eq 'Agent,Bash') 'Read-SeatLogState collects every call of a parallel batch back to the last result'
    # An unreadable newest log must not send the read to an older, possibly dead, log of the same seat (review of 23b03fb).
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $toolUse)
    (Get-Item $f1).LastWriteTimeUtc = $aNow.AddMinutes(-300)
    $f3 = Join-Path $slProj 'c.jsonl'
    Set-Content -LiteralPath $f3 -Encoding utf8 -Value @($title, $result)
    $lock = [IO.File]::Open($f3, 'Open', 'ReadWrite', 'None')
    try { $locked = Read-SeatLogState $slDir 'dev1' } finally { $lock.Dispose() }
    Check ($locked.Found -and $locked.Unreadable -and $locked.Pending -eq '') "Read-SeatLogState: a newest log that can't be opened is unknown, not the older log's pending call (got $($locked | ConvertTo-Json -Compress))"
    Remove-Item -LiteralPath $f3 -Force
    (Get-Item $f1).LastWriteTimeUtc = $aNow
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $book)
    # A newer log of another seat is not this seat's; the newest of two for one seat wins.
    $f2 = Join-Path $slProj 'b.jsonl'
    Set-Content -LiteralPath $f2 -Encoding utf8 -Value @('{"type":"custom-title","customTitle":"mailbot.qa"}', $toolUse)
    Check ((Read-SeatLogState $slDir 'dev1').Pending -eq '') 'Read-SeatLogState matches the seat by its title, not by the newest file'
    Check (-not (Read-SeatLogState $slDir 'review').Found) 'Read-SeatLogState says not found for a seat with no log'
    Check (-not (Read-SeatLogState (Join-Path $slDir 'nope') 'dev1').Found) 'Read-SeatLogState says not found for a missing root'
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $toolUse, '{"type":"user","message":{"content":[')
    Check ((Read-SeatLogState $slDir 'dev1').Unreadable) 'Read-SeatLogState: an unparsable newest line is unreadable, not an older pending call'
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $book)
    Check ((Read-SeatLogState $slDir 'dev1').Unreadable) 'Read-SeatLogState says unreadable when the tail holds no conversation line'
    # #2521: sub-agent transcripts live in <session id>/subagents/agent-*.jsonl, their records marked isSidechain.
    $ts = $aNow.AddMinutes(-60).ToString('o')
    $agentCall = '{"type":"assistant","timestamp":"' + $ts + '","message":{"content":[{"type":"tool_use","id":"t5","name":"Agent","input":{}}]}}'
    $subDir = Join-Path $slProj 'a\subagents'
    New-Item -ItemType Directory -Force $subDir | Out-Null
    $subUse = '{"type":"assistant","isSidechain":true,"agentId":"x1","message":{"content":[{"type":"tool_use","id":"s1","name":"Bash","input":{}}]}}'
    $subRes = '{"type":"user","isSidechain":true,"agentId":"x1","message":{"content":[{"type":"tool_result","tool_use_id":"s1","content":"ok"}]}}'
    $subAtt = '{"type":"attachment","isSidechain":true,"attachment":{"type":"x"}}'
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $agentCall)
    (Get-Item $f1).LastWriteTimeUtc = $aNow.AddMinutes(-59)
    Check ($null -eq (Read-SeatLogState $slDir 'dev1').Sub) 'Read-SeatLogState: a pending Agent call with no subagents folder has no sub state'
    $fOld = Join-Path $subDir 'agent-old.jsonl'
    Set-Content -LiteralPath $fOld -Encoding utf8 -Value @($book, $subUse)
    (Get-Item $fOld).LastWriteTimeUtc = $aNow.AddMinutes(-200)
    Check ($null -eq (Read-SeatLogState $slDir 'dev1').Sub) 'Read-SeatLogState: a transcript older than the pending Agent call does not count'
    $fNew = Join-Path $subDir 'agent-new.jsonl'
    Set-Content -LiteralPath $fNew -Encoding utf8 -Value @($book, $subRes, $subUse, $subAtt)
    (Get-Item $fNew).LastWriteTimeUtc = $aNow.AddMinutes(-30)
    $ss = Read-SeatLogState $slDir 'dev1'
    Check ($ss.AgentCallAt -and [Math]::Abs(($ss.AgentCallAt - $aNow.AddMinutes(-60)).TotalSeconds) -lt 2) 'Read-SeatLogState returns the time of the pending Agent call'
    Check ($ss.Sub -and $ss.Sub.SubPending -eq 'Bash' -and -not $ss.Sub.Unreadable -and [Math]::Abs(($ss.Sub.SubModified - $aNow.AddMinutes(-30)).TotalSeconds) -lt 2) "Read-SeatLogState finds the sub-agent's pending Bash call behind an attachment line (got $($ss | ConvertTo-Json -Compress))"
    Set-Content -LiteralPath $fNew -Encoding utf8 -Value @($book, $subUse, $subRes)
    (Get-Item $fNew).LastWriteTimeUtc = $aNow.AddMinutes(-30)
    Check ((Read-SeatLogState $slDir 'dev1').Sub.SubPending -eq '') 'Read-SeatLogState: a sub-agent call followed by its result is not pending'
    # A busy background transcript beside a stuck one: the stuck one decides (the worst state, not the newest file).
    Set-Content -LiteralPath $fNew -Encoding utf8 -Value @($book, $subUse)
    (Get-Item $fNew).LastWriteTimeUtc = $aNow.AddMinutes(-30)
    $fBusy = Join-Path $subDir 'agent-busy.jsonl'
    Set-Content -LiteralPath $fBusy -Encoding utf8 -Value @($book, $subUse.Replace('"Bash"', '"Read"'))
    (Get-Item $fBusy).LastWriteTimeUtc = $aNow.AddMinutes(-1)
    $wr = (Read-SeatLogState $slDir 'dev1').Sub
    Check ($wr.SubPending -eq 'Bash' -and [Math]::Abs(($wr.SubModified - $aNow.AddMinutes(-30)).TotalSeconds) -lt 2) "Read-SubAgentState: a busy transcript does not hide a stuck one (got $($wr | ConvertTo-Json -Compress))"
    Set-Content -LiteralPath $fNew -Encoding utf8 -Value @($book, $subUse, $subRes)
    (Get-Item $fNew).LastWriteTimeUtc = $aNow.AddMinutes(-30)
    Set-Content -LiteralPath $fBusy -Encoding utf8 -Value @($book, $subUse.Replace('"Bash"', '"Agent"'))
    (Get-Item $fBusy).LastWriteTimeUtc = $aNow.AddMinutes(-1)
    Check ((Read-SeatLogState $slDir 'dev1').Sub.SubPending -notmatch 'Bash') 'Read-SubAgentState: finished and nested-Agent transcripts raise nothing'
    Remove-Item -LiteralPath $fBusy -Force
    # An Agent record with an unparsable time keeps the good time from the batch.
    $badTs = $agentCall.Replace($ts, 'nope').Replace('"t5"', '"t6"')
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $badTs, $agentCall)
    (Get-Item $f1).LastWriteTimeUtc = $aNow.AddMinutes(-59)
    Check ($null -ne (Read-SeatLogState $slDir 'dev1').AgentCallAt) 'Read-SeatLogState keeps a parsable Agent call time when a newer record in the batch has none'
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $agentCall)
    (Get-Item $f1).LastWriteTimeUtc = $aNow.AddMinutes(-59)
    Set-Content -LiteralPath $fNew -Encoding utf8 -Value @($book, $subUse, '{"type":"user","isSidechain":true,"message":{"content":[')
    (Get-Item $fNew).LastWriteTimeUtc = $aNow.AddMinutes(-30)
    Set-Content -LiteralPath $fNew -Encoding utf8 -Value @($book, $subUse, '{"type":"user","isSidechain":true,"message":{"content":[')
    (Get-Item $fNew).LastWriteTimeUtc = $aNow.AddMinutes(-30)
    Check ((Read-SeatLogState $slDir 'dev1').Sub.Unreadable) 'Read-SeatLogState: an unparsable sub-agent line is unreadable, not an older pending call'
    $lock = [IO.File]::Open($fNew, 'Open', 'ReadWrite', 'None')
    try { $sl = Read-SeatLogState $slDir 'dev1' } finally { $lock.Dispose() }
    Check ($sl.Sub.Unreadable) 'Read-SeatLogState: a sub-agent transcript that cannot be opened is unreadable, not skipped for an older file'
    Set-Content -LiteralPath $f1 -Encoding utf8 -Value @($title, $toolUse, $agentCall)
    (Get-Item $f1).LastWriteTimeUtc = $aNow.AddMinutes(-59)
    Check ($null -ne (Read-SeatLogState $slDir 'dev1').Pending -and $null -eq (Read-SeatLogState $slDir 'dev1').Sub) 'Read-SeatLogState: a Bash call beside the Agent call is judged on the seat log, with no sub state'
} finally { Remove-Item -Recurse -Force -LiteralPath $slDir -ErrorAction SilentlyContinue }

# End to end: both rows print, are counted, and fail the sweep.
$mbDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-1464-$PID"
New-Item -ItemType Directory -Force $mbDir | Out-Null
try {
    $mbFix = Join-Path $mbDir 'prs.json'
    @{ data = @{ repository = @{ pullRequests = @{ nodes = @() } } }
        alertInputs = @{ nightlyRuns = @(); openIssues = @(); mainPushRuns = @($mpFail); mainPushFailedJobs = @('changes'); tunnel = @{ down = $false }
            seatTasks = @(@{ seat = 'dev1'; item = '#950' }); seatLogs = @(@{ seat = 'dev1'; found = $true; modified = '2026-12-12T11:00:00Z'; pendingTool = 'Bash' }) } } |
        ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $mbFix -Encoding utf8
    $mbOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $mbFix -Now '2026-12-12T12:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($mbOut -match 'SEAT-BLOCKED' -and $mbOut -match 'MAIN PUSH FAILED' -and $mbOut -match '2 alert\(s\)') "the sweep prints SEAT-BLOCKED and MAIN PUSH FAILED and counts them: $mbOut"
    Check ($LASTEXITCODE -eq 1) 'these rows fail the sweep'
} finally { Remove-Item -Recurse -Force -LiteralPath $mbDir -ErrorAction SilentlyContinue }

# The alert reads: no variable named like a parameter (PowerShell names ignore case: $since is -Since), and each
# read in its own try, so one failing never clears another's result (#2061 review).
$sweepText = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'pr-sweep.ps1')
$alertBlock = $sweepText.Substring($sweepText.IndexOf('$alerts = @()'), $sweepText.IndexOf('$alerts += @(Get-NightlyRows') - $sweepText.IndexOf('$alerts = @()'))
Check ($alertBlock -notmatch '(?i)\$since\b') 'the alert reads use no variable named since (it is the -Since parameter)'
Check ([regex]::Matches($alertBlock, '\btry \{').Count -ge 4) 'each alert read has its own try'

# End to end through the script: the rows print under ALERTS and fail the sweep; a clean fixture prints none.
$alDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-alerts-$PID"
New-Item -ItemType Directory -Force $alDir | Out-Null
try {
    $alFix = Join-Path $alDir 'prs.json'
    $alBody = @{ data = @{ repository = @{ pullRequests = @{ nodes = @() } } }
        alertInputs = @{ nightlyRuns = @($failedRun); nightlyFailedJobs = @('android-release'); openIssues = @($iss[0]); tunnel = @{ down = $false } } } | ConvertTo-Json -Depth 10
    Set-Content -LiteralPath $alFix -Encoding utf8 -Value $alBody
    $alOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $alFix -Now '2026-12-12T12:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($alOut -match 'NIGHTLY-FAILED' -and $alOut -match 'FLAKY-UNSPECCED' -and $alOut -match '2 alert\(s\)') "the sweep prints the alert rows and counts them: $alOut"
    Check ($LASTEXITCODE -eq 1) 'an alert row fails the sweep'
} finally { Remove-Item -Recurse -Force -LiteralPath $alDir -ErrorAction SilentlyContinue }


# #1979: the sweep's issue list is flat. Nothing flagged: 0 issues, exit 0, `issues` is []; two
# ISSUE-OPEN-AFTER-MERGE rows and a SPECCED-UNLABELLED row count as 3, in the json and the table.
$isDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-issues-$PID"
New-Item -ItemType Directory -Force $isDir | Out-Null
$savedFleet = $env:MERGE_FLEET_ACCOUNT
try {
    $isScript = Join-Path $PSScriptRoot 'pr-sweep.ps1'
    $cleanFix = Join-Path $isDir 'clean.json'
    Set-Content -LiteralPath $cleanFix -Encoding utf8 -Value '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}'
    $cleanOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $isScript -Json $cleanFix -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($LASTEXITCODE -eq 0 -and $cleanOut -match '; 0 issue\(s\) flagged;') "a clean sweep flags 0 issues and exits 0 (exit $LASTEXITCODE): $cleanOut"
    $cleanJson = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $isScript -Json $cleanFix -Out json -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($cleanJson -match '"issues":\s*\[\s*\]' -and $cleanJson -notmatch '"issues":\s*\[\s*\[') "-Out json gives issues: [] for a clean sweep: $cleanJson"

    $env:MERGE_FLEET_ACCOUNT = 'fleet-account'
    $rowsFix = Join-Path $isDir 'rows.json'
    @{ data = @{ repository = @{ pullRequests = @{ nodes = @() }
                mergedPrs = @{ nodes = @(
                        @{ number = 901; baseRefName = 'website'; body = 'Closes #801'; mergedAt = '2026-12-12T10:00:00Z' },
                        @{ number = 902; baseRefName = 'website'; body = 'Closes #802'; mergedAt = '2026-12-12T10:00:00Z' }) }
                closedIssues = @{ nodes = @() } }
            openIssues = @{ nodes = @(@{ number = 803; labels = @{ nodes = @() }
                        comments = @{ nodes = @(@{ createdAt = '2026-12-12T06:00:00Z'; author = @{ login = 'fleet-account' }; body = "**mailbot.spec:**`n`n<!-- mailcrane:spec -->`n`nGoal" }) } }) } }
        issueStates = @{ '801' = 'OPEN'; '802' = 'OPEN' } } | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $rowsFix -Encoding utf8
    $rowsOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $isScript -Json $rowsFix -NoBoard -NoBus -NoHeavy -NoMemory -Now '2026-12-12T12:00:00Z' 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($rowsOut -match '; 3 issue\(s\) flagged;' -and $LASTEXITCODE -eq 1) "2 ISSUE-OPEN-AFTER-MERGE and 1 SPECCED-UNLABELLED count 3 and exit 1: $rowsOut"
    Check (@([regex]::Matches($rowsOut, '(?m)^\s*80[123]\s+(ISSUE-OPEN-AFTER-MERGE|SPECCED-UNLABELLED)')).Count -eq 3) "the table prints one line per issue row: $rowsOut"
    $rowsJson = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $isScript -Json $rowsFix -Out json -NoBoard -NoBus -NoHeavy -NoMemory -Now '2026-12-12T12:00:00Z' 2>&1 | ForEach-Object { "$_" }) -join "`n" | ConvertFrom-Json
    $jr = @($rowsJson.issues)
    Check ($jr.Count -eq 3 -and @($jr | Where-Object { $_.Issue -and $_.Flag -and $_.Detail }).Count -eq 3) "-Out json issues holds 3 flat objects with Issue, Flag and Detail (got $($jr.Count))"
} finally {
    if ($savedFleet) { $env:MERGE_FLEET_ACCOUNT = $savedFleet } else { Remove-Item Env:\MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force -LiteralPath $isDir -ErrorAction SilentlyContinue
}
# Get-IssueRows with 0, 1 and 2 rows: always a flat list, however the caller counts it.
$noIssue = Get-IssueRows @{ data = @{ repository = @{ mergedPrs = @{ nodes = @() }; closedIssues = @{ nodes = @() } } } } $now { param($n) 'OPEN' }
Check (@($noIssue).Count -eq 0) '#1979: Get-IssueRows gives no rows for no PRs'
foreach ($want in 1, 2) {
    $mp = @(1..$want | ForEach-Object { @{ number = 900 + $_; baseRefName = 'website'; body = "Closes #$(800 + $_)" } })
    $got = Get-IssueRows @{ data = @{ repository = @{ mergedPrs = @{ nodes = $mp }; closedIssues = @{ nodes = @() } } } } $now { param($n) 'OPEN' }
    Check (@($got).Count -eq $want -and "$($got[0].Flag)" -eq 'ISSUE-OPEN-AFTER-MERGE') "#1979: Get-IssueRows gives $want flat row(s) (got $(@($got).Count))"
}

# The flaky-issue read (#2061): "[]" is an empty answer, a nested list from ConvertFrom-JsonList doesn't fail it,
# and a failed gh call is the only unknown.
$flakyReads = @(@('--search', 'flaky in:title'), @('--label', 'flaky'))
$readNone = Read-FlakyIssueCandidates { param($a) '[]' } 'o/n' $flakyReads
Check ($null -ne $readNone -and @($readNone.Issues).Count -eq 0 -and -not $readNone.Truncated) 'the flaky issue read treats [] as no issues, not a failure'
$readTwo = Read-FlakyIssueCandidates { param($a) '[{"number":5,"title":"flaky a","labels":[],"createdAt":"2026-12-12T08:00:00Z"},{"number":6,"title":"flake b","labels":[],"createdAt":"2026-12-12T08:00:00Z"}]' } 'o/n' $flakyReads
Check ($null -ne $readTwo -and @($readTwo.Issues).Count -eq 2) 'the flaky issue read merges the same issues from several searches by number'
Check ($null -eq (Read-FlakyIssueCandidates { param($a) $null } 'o/n' $flakyReads)) 'the flaky issue read is $null when gh failed'
$readOne = Read-FlakyIssueCandidates { param($a) '[{"number":5,"title":"flaky a","labels":[],"createdAt":"2026-12-12T08:00:00Z"}]' } 'o/n' @(, @('--label', 'flaky'))
Check ($null -ne $readOne -and @($readOne.Issues).Count -eq 1) 'the flaky issue read handles a single issue'

# FLAKY rows (#1951): fixtures shaped like the runs listing, the jobs lists and the logs of the Actions API.
$esc = [char]27
$flNow = [datetime]::Parse('2026-12-12T12:00:00Z').ToUniversalTime()
function New-FlRun([int64] $Id, [string] $Conclusion, [string] $Event, [string] $Sha, [string] $Created, [int] $Attempt = 1, [string] $Branch = 'feature', $Pr = $null) {
    @{ id = $Id; run_attempt = $Attempt; conclusion = $Conclusion; event = $Event; head_sha = $Sha; head_branch = $Branch; created_at = $Created
        pull_requests = @(if ($Pr) { @{ number = $Pr } }) }
}
function New-FlJob([int64] $Id, [string] $Name = 'test', [string] $Step = 'Run cargo xtask ci --strict --only test', [string] $Conclusion = 'failure') {
    @{ id = $Id; name = $Name; conclusion = $Conclusion; steps = @(@{ number = 1; name = 'Set up job'; conclusion = 'success' }, @{ number = 2; name = $Step; conclusion = $Conclusion }) }
}
$nextestLine = "2026-12-12T10:01:02.1234567Z $esc[31m        FAIL$esc[0m [   0.123s] mailcrane-store sync::tests::flaky_one"
$longName = 'x' * 500
$flFix = @{
    flakyRuns = @(
        (New-FlRun 100 'success' 'pull_request' ('a' * 40) '2026-12-12T10:30:00Z' 2 'feature' 11),
        (New-FlRun 200 'failure' 'merge_group' ('b' * 40) '2026-12-12T09:00:00Z' 1 'gh-readonly-queue/main/pr-77-abc123'),
        (New-FlRun 201 'success' 'pull_request' ('c' * 40) '2026-12-12T09:30:00Z' 1 'feature' 77),
        (New-FlRun 300 'failure' 'pull_request' ('d' * 40) '2026-12-12T08:00:00Z' 1 'fix' 12),
        (New-FlRun 301 'success' 'pull_request' ('e' * 40) '2026-12-12T08:30:00Z' 1 'fix' 12),
        (New-FlRun 400 'success' 'pull_request' ('f' * 40) '2026-12-12T07:00:00Z' 2 'feature' 13),
        (New-FlRun 500 'cancelled' 'pull_request' ('1' * 40) '2026-12-12T06:00:00Z' 1 'feature' 14),
        (New-FlRun 501 'success' 'pull_request' ('1' * 40) '2026-12-12T06:30:00Z' 1 'feature' 14),
        (New-FlRun 600 'success' 'pull_request' ('2' * 40) '2026-12-12T05:30:00Z' 2 'feature' 15),
        (New-FlRun 700 'cancelled' 'pull_request' ('3' * 40) '2026-12-12T04:00:00Z' 1 'feature' 16),
        (New-FlRun 701 'success' 'pull_request' ('3' * 40) '2026-12-12T04:30:00Z' 1 'feature' 16))
    flakyJobs = @{
        '100/1' = @((New-FlJob 1001))
        '200/1' = @((New-FlJob 2001 'windows (1/2)'))
        '300/1' = @((New-FlJob 3001))
        '400/1' = @((New-FlJob 4001 'test' 'Install toolchain'), (New-FlJob 4002 'ci-ok' 'Every needed job passed'))
        '500/1' = @((New-FlJob 5001 'test' 'Run cargo xtask ci --strict --only test' 'cancelled'))
        '600/1' = @((New-FlJob 6001))
        '700/1' = @((New-FlJob 7001 'test' 'Run cargo xtask ci --strict --only test' 'failure'), (New-FlJob 7002 'windows (1/2)' 'Run cargo xtask ci --strict --only test' 'cancelled'))
    }
    flakyLogs = @{ '1001' = "$nextestLine`n2026-12-12T10:01:03Z other output"; '2001' = '        TIMEOUT [  60.000s] mailcrane-sync idle::wakes_up'; '6001' = "        FAIL [   1.0s] crate $longName$esc[0m"; '7001' = '        FAIL [   2.0s] a-bin b::cancelled_one' }
    flakyIssues = @{}
}
function Merge-Fl($Base, $Extra) { $h = $Base.Clone(); foreach ($k in $Extra.Keys) { $h[$k] = $Extra[$k] }; $h }
function ConvertTo-FlFixture($Fix) { $Fix | ConvertTo-Json -Depth 12 | ConvertFrom-Json }
function New-FlCounter($Io) {
    $count = @{ n = 0 }
    $wrapped = @{}
    foreach ($k in $Io.Keys) { $inner = $Io[$k]; $wrapped[$k] = { $count.n++; & $inner @args }.GetNewClosure() }
    return @{ Io = $wrapped; Count = $count }
}
$flState = Read-FlakyState ''
$flRes = Get-FlakeTestRows (New-FlakyFixtureIo (ConvertTo-FlFixture $flFix)) $flState $flNow
$flRows = @($flRes.Rows)
Check ($flRows.Count -eq 3) "FLAKY: a re-run pass, a cancelled-by-failure then pass and a long name give 3 rows (a run that a failed job left "cancelled" counts); a merge-queue run, a fix by a new push, a plain cancel and an Install toolchain failure give none (got $($flRows.Count): $(($flRows | ForEach-Object { $_.text }) -join ' | '))"
$r1 = @($flRows | Where-Object { $_.runId -eq 100 })
Check ($r1.Count -eq 1 -and $r1[0].test -eq 'mailcrane-store sync::tests::flaky_one' -and $r1[0].job -eq 'test' -and $r1[0].attempt -eq 1 -and $r1[0].pr -eq 11 -and $null -eq $r1[0].issue) 'FLAKY: a re-run that passed after a failed attempt 1 names the nextest test, with no issue yet'
Check ($r1[0].text -eq 'FLAKY test > Run cargo xtask ci --strict --only test: mailcrane-store sync::tests::flaky_one  PR #11  run 100 attempt 1  UNFILED') "FLAKY: the row text (got '$($r1[0].text)')"
Check (@($flRows | Where-Object { $_.runId -eq 200 }).Count -eq 0) 'FLAKY: a failed merge-queue run is no candidate (its PR head cannot be read: squash commits, no pull_requests)'
$r2 = @($flRows | Where-Object { $_.runId -eq 700 })
Check ($r2.Count -eq 1 -and $r2[0].test -eq 'a-bin b::cancelled_one' -and $r2[0].pr -eq 16 -and $r2[0].job -eq 'test') "FLAKY: a run that ended cancelled (cancel-on-test) names the job that failed, not the cancelled one (got '$($r2.text)')"
$r3 = @($flRows | Where-Object { $_.runId -eq 600 })
Check ($r3.Count -eq 1 -and $r3[0].test.Length -le 200 -and $r3[0].test -notmatch "[\x00-\x1f]" -and $r3[0].test.StartsWith('crate xxx')) "FLAKY: ANSI escapes are stripped and a 500-character name is capped at 200 (got length $($r3[0].test.Length))"
Check ((@($flRows | ForEach-Object { $_.runId }) -join ',') -eq '100,600,700') "FLAKY: rows are newest first (got $(($flRows | ForEach-Object { $_.runId }) -join ','))"

# The issue match: a member's open Flaky: issue files it; an outsider's, or a title that isn't Flaky:, doesn't; closed flags again.
function FlIssueRows($Found) {
    $f = ConvertTo-FlFixture (Merge-Fl $flFix @{ flakyIssues = @{ flaky_one = $Found } })
    @((Get-FlakeTestRows (New-FlakyFixtureIo $f) (Read-FlakyState '') $flNow).Rows | Where-Object { $_.runId -eq 100 })[0]
}
$m = FlIssueRows @(@{ number = 50; title = 'Flaky: sync::tests::flaky_one fails on CI'; state = 'OPEN'; authorAssociation = 'MEMBER' })
Check ($m.issue -eq 50 -and $m.issueState -eq 'open' -and -not $m.flagged -and $m.text -match 'filed #50$') 'FLAKY: an open Flaky: issue by a member files it, no flag'
$m = FlIssueRows @(@{ number = 51; title = 'Flaky: sync::tests::flaky_one'; state = 'OPEN'; authorAssociation = 'NONE' })
Check ($null -eq $m.issue -and $m.flagged -and $m.text -match 'UNFILED$') 'FLAKY: a Flaky: issue by an outside author is ignored'
$m = FlIssueRows @(@{ number = 52; title = 'sync::tests::flaky_one is slow'; state = 'OPEN'; authorAssociation = 'OWNER' })
Check ($null -eq $m.issue -and $m.flagged) 'FLAKY: an issue whose title does not start with Flaky: is ignored'
$m = FlIssueRows @(@{ number = 53; title = 'flaky: flaky_one'; state = 'CLOSED'; authorAssociation = 'COLLABORATOR' })
Check ($m.issue -eq 53 -and $m.issueState -eq 'closed' -and $m.flagged -and $m.text -match 'filed #53 \(closed: flaked again\)$') 'FLAKY: a closed match is flagged (flaked again)'
$m = FlIssueRows @(@{ number = 53; title = 'flaky: flaky_one'; state = 'CLOSED'; authorAssociation = 'OWNER' }, @{ number = 54; title = 'Flaky: flaky_one again'; state = 'OPEN'; authorAssociation = 'OWNER' })
Check ($m.issue -eq 54 -and -not $m.flagged) 'FLAKY: an open match wins over a closed one'

# Names: one fixture line per log format.
Check ((Get-FlakyTestNames $nextestLine)[0] -eq 'mailcrane-store sync::tests::flaky_one') 'FLAKY: the nextest FAIL line names <binary> <test>'
Check ((Get-FlakyTestNames '        TIMEOUT [ 180.002s] a-bin b::c')[0] -eq 'a-bin b::c') 'FLAKY: the nextest TIMEOUT line names the test'
Check ((Get-FlakyTestNames 'ComposeViewModelTest > sends the mail FAILED')[0] -eq 'ComposeViewModelTest > sends the mail') 'FLAKY: the Gradle FAILED line names class > test'
Check ((Get-FlakyTestNames '::error title=Fleet script tests::failed: pr-sweep.test.ps1, merge.test.ps1')[1] -eq 'merge.test.ps1') 'FLAKY: the fleet ::error line names each failed script'
Check ((Get-FlakyTestNames 'FAIL gh-call.test.ps1')[0] -eq 'gh-call.test.ps1') 'FLAKY: the fleet FAIL line names the script'
Check ((Get-FlakyTestNames ((1..8 | ForEach-Object { "        FAIL [ 1.0s] b t$_" }) -join "`n")).Count -eq 5) 'FLAKY: at most 5 names per job'
Check ((Get-FlakySearchName 'mailcrane-store sync::tests::foo[param]') -eq 'foo' -and (Get-FlakySearchName 'A > b c') -eq 'b c' -and (Get-FlakySearchName 'bin ns::gen::<T>') -eq 'gen') 'FLAKY: the search name is the last segment, parameters and generics cut'

# The cache: a second sweep within the ttl makes no call; the cache file survives a round trip.
$flFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-flaky-$PID.json"
try {
    $c1 = New-FlCounter (New-FlakyFixtureIo (ConvertTo-FlFixture $flFix))
    $st1 = Read-FlakyState $flFile
    $first = @((Get-FlakeTestRows $c1.Io $st1 $flNow).Rows)
    Save-FlakyState $flFile $st1
    $c2 = New-FlCounter (New-FlakyFixtureIo (ConvertTo-FlFixture $flFix))
    $second = @((Get-FlakeTestRows $c2.Io (Read-FlakyState $flFile) $flNow.AddMinutes(5)).Rows)
    Check ($c1.Count.n -gt 0 -and $c2.Count.n -eq 0 -and $second.Count -eq $first.Count) "FLAKY: a second sweep within the ttl makes no call (first $($c1.Count.n), second $($c2.Count.n))"
    $c3 = New-FlCounter (New-FlakyFixtureIo (ConvertTo-FlFixture $flFix))
    $null = Get-FlakeTestRows $c3.Io (Read-FlakyState $flFile) $flNow.AddMinutes(11)
    Check ($c3.Count.n -ge 1) 'FLAKY: after the listing ttl the listing is read again'
    Set-Content -LiteralPath $flFile -Value 'not json {'
    Check ((Read-FlakyState $flFile).jobs.Count -eq 0) 'FLAKY: a bad cache file is discarded'
} finally { Remove-Item -Force -LiteralPath $flFile -ErrorAction SilentlyContinue }
$cNone = Get-FlakeTestRows @{ Runs = { $null } } (Read-FlakyState '') $flNow
Check ($cNone.Rows.Count -eq 0 -and $cNone.Notes[0] -match 'could not be read') 'FLAKY: an unreadable run list is a note, never an error'

# Review: a log that could not be read is retried after an hour, not cached for 7 days; a run with no created_at
# doesn't drop the whole check; a group commit with one parent (no PR head) is cached, so it costs one call.
$gone = ConvertTo-FlFixture $flFix
$goneIo = New-FlakyFixtureIo $gone
$goneIo.Log = { param($id) $null }
$goneState = Read-FlakyState ''
$goneRows = @((Get-FlakeTestRows $goneIo $goneState $flNow).Rows)
Check ($goneRows.Count -ge 1 -and $goneRows[0].test -eq '(test not found in log)' -and -not $goneRows[0].flagged -and $goneRows[0].text -match 'no test name in the log$') 'FLAKY: an unreadable log gives "(test not found in log)", shown but not flagged (no issue could clear it)'
Check (Test-FlakyFresh $goneState.logs['100/1/1001'] $flNow.AddMinutes(30) $FlakyLogTtl -and -not (Test-FlakyFresh $goneState.logs['100/1/1001'] $flNow.AddHours(2) $FlakyLogTtl)) 'FLAKY: an unreadable log is cached for an hour only'
$badRun = ConvertTo-FlFixture (Merge-Fl $flFix @{ flakyRuns = @($flFix.flakyRuns) + @(@{ id = 999; run_attempt = 1; conclusion = $null; event = 'pull_request'; head_sha = ('9' * 40); head_branch = 'x'; created_at = $null; pull_requests = @() }) })
Check (@((Get-FlakeTestRows (New-FlakyFixtureIo $badRun) (Read-FlakyState '') $flNow).Rows).Count -eq 3) 'FLAKY: a run with no created_at is skipped, the other rows stay'

# Review round 2: whole-word title match, closedAt against the run, the live Issues reader against what gh really
# has (search/issues items: author_association, closed_at; `gh issue list --json` has no authorAssociation).
$m = FlIssueRows @(@{ number = 55; title = 'Flaky: flaky_one_twice fails'; state = 'OPEN'; authorAssociation = 'OWNER' })
Check ($null -eq $m.issue -and $m.flagged) 'FLAKY: flaky_one does not match an issue about flaky_one_twice (whole word)'
$m = FlIssueRows @(@{ number = 56; title = 'Flaky: sync::tests::flaky_one, again'; state = 'OPEN'; authorAssociation = 'OWNER' })
Check ($m.issue -eq 56) 'FLAKY: a whole word followed by punctuation matches'
$m = FlIssueRows @(@{ number = 57; title = 'Flaky: flaky_one'; state = 'CLOSED'; authorAssociation = 'OWNER'; closedAt = '2026-12-12T11:00:00Z' })
Check ($m.issue -eq 57 -and -not $m.flagged -and $m.text -match 'filed #57 \(closed since\)$') 'FLAKY: an issue closed after the failing run (10:30) is its fix: filed, no flag'
$m = FlIssueRows @(@{ number = 58; title = 'Flaky: flaky_one'; state = 'CLOSED'; authorAssociation = 'OWNER'; closedAt = '2026-12-11T11:00:00Z' })
Check ($m.issue -eq 58 -and $m.flagged -and $m.text -match 'closed: flaked again') 'FLAKY: an issue closed before the failing run means it flaked again'
$gradle = Select-FlakyIssue @(@{ number = 60; title = 'Flaky: ComposeViewModelTest sends the mail'; state = 'open'; authorAssociation = 'MEMBER' }) 'sends the mail' ([datetime]'2026-12-12T10:00:00Z')
Check ($gradle.Number -eq 60) 'FLAKY: a multi-word Gradle name matches as a phrase'

$ghCalls = New-Object System.Collections.Generic.List[object]
$fakeGh = {
    param($a)
    $ghCalls.Add($a)
    # What gh really does: `issue list --json authorAssociation` is an unknown field (exit 1, no output).
    if ("$($a[0])" -eq 'issue') { return $null }
    if ("$($a[1])" -like 'search/issues?*') {
        return '{"total_count":1,"items":[{"number":9,"title":"Flaky: sends the mail","state":"closed","author_association":"MEMBER","closed_at":"2026-12-12T11:00:00Z","pull_request":null}]}'
    }
    return $null
}.GetNewClosure()
$liveIo = New-FlakyLiveIo $fakeGh 'o/n' $flNow
$li = @(& $liveIo.Issues 'sends the mail')
Check ($li.Count -eq 1 -and $li[0].number -eq 9 -and $li[0].authorAssociation -eq 'MEMBER' -and $li[0].closedAt -eq '2026-12-12T11:00:00Z' -and $li[0].state -eq 'closed') "FLAKY: the live Issues reader maps search items (author_association, closed_at) (got $($li | ConvertTo-Json -Compress))"
$q = [uri]::UnescapeDataString("$($ghCalls[0][1])")
Check ($ghCalls[0][0] -eq 'api' -and $q -match 'repo:o/n' -and $q -match 'is:issue' -and $q -match 'sends the mail' -and $q -notmatch '"') "FLAKY: the live Issues reader asks the search API with no phrase quotes (got '$q')"
$sel = Select-FlakyIssue $li 'sends the mail' ([datetime]'2026-12-12T10:00:00Z')
Check ($sel.Number -eq 9 -and $sel.State -eq 'closed' -and $sel.Since) 'FLAKY: a live search item filed by a member, closed after the run, is filed'
$failIo = New-FlakyFixtureIo (ConvertTo-FlFixture $flFix)
$failIo.Issues = { param($name) $null }
$failRows = @((Get-FlakeTestRows $failIo (Read-FlakyState '') $flNow).Rows | Where-Object { $_.runId -eq 100 })
Check ($failRows.Count -eq 1 -and -not $failRows[0].flagged -and $failRows[0].text -match 'issue search failed$') 'FLAKY: a failed issue search is shown as such and not flagged (no duplicate Flaky: issue to file)'
$chain = @((New-FlRun 800 'failure' 'pull_request' ('4' * 40) '2026-12-12T03:00:00Z' 2 'feature' 17), (New-FlRun 801 'success' 'pull_request' ('4' * 40) '2026-12-12T03:30:00Z' 1 'feature' 17), (New-FlRun 802 'success' 'push' ('4' * 40) '2026-12-12T03:40:00Z' 1 'main'))
$cc = Get-FlakyCandidates $chain
Check (@($cc).Count -eq 1 -and @($cc[0].Attempts).Count -eq 2 -and $cc[0].Run.id -eq 800) 'FLAKY: a run that failed twice then a later pass looks at both attempts, once; a green push run of another event is no pass'
Check ((Format-FlakyLogLine ([string][char]0xFEFF + 'FAIL a.test.ps1')) -eq 'FAIL a.test.ps1') 'FLAKY: a log BOM is stripped from the first line'
$nullIo = New-FlakyLiveIo { param($a) $null } 'o/n' $flNow
Check ($null -eq (& $nullIo.Issues 'x')) 'FLAKY: a failed search is $null (unknown), not an empty list'
$emptyIo = New-FlakyLiveIo { param($a) '{"total_count":0,"items":[]}' } 'o/n' $flNow
$emptyGot = & $emptyIo.Issues 'x'
Check ($null -ne $emptyGot -and @($emptyGot).Count -eq 0) 'FLAKY: an empty search is an empty list, not unknown'

# End to end through the script: a table row and exit 1 for UNFILED, the json `flaky` array, and a filed one
# alone doesn't flag.
$flDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-flaky-e2e-$PID"
New-Item -ItemType Directory -Force $flDir | Out-Null
try {
    $e2e = ConvertTo-FlFixture (Merge-Fl $flFix @{ data = @{ repository = @{ pullRequests = @{ nodes = @() } } } })
    $e2eFile = Join-Path $flDir 'prs.json'
    $e2e | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $e2eFile -Encoding utf8
    $flScript = Join-Path $PSScriptRoot 'pr-sweep.ps1'
    $flOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $flScript -Json $e2eFile -Now '2026-12-12T12:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($flOut -match 'FLAKY test > Run cargo xtask ci --strict --only test: mailcrane-store sync::tests::flaky_one  PR #11  run 100 attempt 1  UNFILED' -and $flOut -match '3 flaky test\(s\) to file' -and $LASTEXITCODE -eq 1) "the sweep prints the FLAKY rows, counts them and exits 1: $flOut"
    $flJson = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $flScript -Json $e2eFile -Out json -Now '2026-12-12T12:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n" | ConvertFrom-Json
    $fj = @($flJson.flaky)
    Check ($fj.Count -eq 3 -and $fj[0].runId -eq 100 -and $fj[0].test -and $fj[0].job -and $fj[0].step -and $fj[0].headSha -and $fj[0].event -eq 'pull_request' -and $fj[0].PSObject.Properties['issue'] -and $fj[0].PSObject.Properties['issueState']) "-Out json has the flaky array with its fields (got $($fj.Count))"
    # Every flake filed: no flag.
    $filedFix = ConvertTo-FlFixture (Merge-Fl $flFix @{ data = @{ repository = @{ pullRequests = @{ nodes = @() } } }
            flakyIssues = @{ flaky_one = @(@{ number = 50; title = 'Flaky: flaky_one'; state = 'OPEN'; authorAssociation = 'MEMBER' }); cancelled_one = @(@{ number = 51; title = 'Flaky: cancelled_one'; state = 'OPEN'; authorAssociation = 'OWNER' })
                ("x" * 194) = @(@{ number = 52; title = 'Flaky: ' + ('x' * 194); state = 'OPEN'; authorAssociation = 'OWNER' }) } })
    $filedFile = Join-Path $flDir 'filed.json'
    $filedFix | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $filedFile -Encoding utf8
    $filedOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $flScript -Json $filedFile -Now '2026-12-12T12:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($filedOut -match 'filed #50' -and $filedOut -match '0 flaky test\(s\) to file' -and $LASTEXITCODE -eq 0) "open filed flakes alone don't flag the sweep (exit $LASTEXITCODE): $filedOut"
} finally { Remove-Item -Recurse -Force -LiteralPath $flDir -ErrorAction SilentlyContinue }

# #1289: outside a repository, the git common dir is '' and nothing throws, under Windows PowerShell 5.1's Stop.
$outDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-notrepo-$PID"
New-Item -ItemType Directory -Force $outDir | Out-Null
$savedCeiling = $env:GIT_CEILING_DIRECTORIES
$env:GIT_CEILING_DIRECTORIES = [IO.Path]::GetTempPath().TrimEnd('\')
Push-Location $outDir
try {
    $threw = $null; $common = 'unset'
    try { $common = Get-GitCommonDir } catch { $threw = $_.Exception.Message }
    Check ($null -eq $threw -and $common -eq '') "Get-GitCommonDir gives '' outside a repository, without throwing (threw: $threw, got '$common')"
} finally {
    Pop-Location
    if ($null -eq $savedCeiling) { Remove-Item Env:GIT_CEILING_DIRECTORIES -ErrorAction SilentlyContinue } else { $env:GIT_CEILING_DIRECTORIES = $savedCeiling }
    Remove-Item -Recurse -Force -LiteralPath $outDir -ErrorAction SilentlyContinue
}
Check ((Get-GitCommonDir) -match '[\\/]') 'Get-GitCommonDir gives the common dir inside a repository'

# #2436: a PR's files past the first 100 are read in full (Expand-PrFiles) for the android/ check (a QA wait), the clash
# map and the migration check. Fixtures: 100 listed core files, totalCount above that.
function Big-Pr([int] $N, [int] $Total) {
    $p = New-Pr $N -Cleared $true -Files @(1..100 | ForEach-Object { "core/f$_.rs" })
    $p.files.totalCount = $Total
    $p
}
function Big-Data([object[]] $Prs) { @{ data = @{ repository = @{ pullRequests = @{ nodes = $Prs } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json }
function Full-List([string[]] $Extra, [string[]] $Status = @(), [string[]] $Previous = @()) {
    $files = @(1..109 | ForEach-Object { "core/f$_.rs" }) + $Extra
    [pscustomobject]@{ Files = $files; Previous = $Previous; Statuses = @($files | ForEach-Object { 'modified' }); Full = $true }
}
$expandCalls = [System.Collections.Generic.List[int]]::new()
$bigData = Big-Data @((Big-Pr 2501 110), (Big-Pr 2502 110), (Big-Pr 2503 100), (New-Pr 2504 -Files @('core/a.rs')))
Expand-PrFiles $bigData { param($pr) $expandCalls.Add([int]$pr.number); if ($pr.number -eq 2501) { Full-List @('android/app/src/main/x.kt') } else { Full-List @('core/y.rs') } }
Check (($expandCalls -join ',') -eq '2501,2502') "only a PR with a totalCount above its listed files is read (a test counts the calls; got '$($expandCalls -join ',')')"
$bigRows = Get-SweepRows $bigData $now { param($pr) [bool]$pr.clearedAtHead } { param($pr) [bool]$pr.qaPassedAtHead }
Check ((@($bigRows | Where-Object { $_.PR -eq 2501 })[0].Waiting) -match 'QA') "an android/ file at position 110 shows the QA wait (got '$((@($bigRows | Where-Object { $_.PR -eq 2501 })[0].Waiting))')"
Check ((@($bigRows | Where-Object { $_.PR -eq 2502 })[0].Waiting) -notmatch 'QA') "no android/ file in the full 110: no QA wait (got '$((@($bigRows | Where-Object { $_.PR -eq 2502 })[0].Waiting))')"
Check (-not $bigData.data.repository.pullRequests.nodes[0].filesCut) 'a read in full is not marked cut short'
# A failed read: counted as android/ (the QA wait shows), marked, and the sweep goes on.
$cutData = Big-Data @((Big-Pr 2505 110))
Expand-PrFiles $cutData { param($pr) $null }
$cutRows = Get-SweepRows $cutData $now { param($pr) [bool]$pr.clearedAtHead } { param($pr) [bool]$pr.qaPassedAtHead }
Check ($cutData.data.repository.pullRequests.nodes[0].filesCut -and $cutRows[0].Waiting -match 'QA') "a failed read counts the PR as android/ (QA wait shown; got '$($cutRows[0].Waiting)')"
$shortData = Big-Data @((Big-Pr 2506 110))
Expand-PrFiles $shortData { param($pr) [pscustomobject]@{ Files = @('core/f1.rs'); Previous = @(); Statuses = @(); Full = $false } }
Check ($shortData.data.repository.pullRequests.nodes[0].filesCut -eq $true) 'a short read is marked cut short'
# A missing totalCount (an older fixture) is the nodes' count: no call.
$noTotal = Big-Data @((New-Pr 2507 -Files @(1..100 | ForEach-Object { "core/f$_.rs" })))
$noTotalCalls = 0
Expand-PrFiles $noTotal { param($pr) $script:noTotalCalls++; $null }
Check ($noTotalCalls -eq 0) 'a PR with no totalCount makes no call'
# A rename out of android/ counts as touching it.
$renData = Big-Data @((Big-Pr 2508 110))
Expand-PrFiles $renData { param($pr) Full-List @('core/x.kt') -Previous @('android/app/src/main/x.kt') }
$renRows = Get-SweepRows $renData $now { param($pr) [bool]$pr.clearedAtHead } { param($pr) [bool]$pr.qaPassedAtHead }
Check ($renRows[0].Waiting -match 'QA') "a file renamed out of android/ shows the QA wait (got '$($renRows[0].Waiting)')"
# Migration clash: 0099 added at position 110 against another PR's 0099.
$migBig = Big-Data @((Big-Pr 2509 110), (Big-Pr 2510 100))
$migBig.data.repository | Add-Member -NotePropertyName mainMigrations -NotePropertyValue ([pscustomobject]@{ entries = @([pscustomobject]@{ name = '0098_a.sql' }) })
$migBig.data.repository.pullRequests.nodes[1].files.nodes = @([pscustomobject]@{ path = "${mig}0099_y.sql"; changeType = 'ADDED' })
Expand-PrFiles $migBig { param($pr) $l = Full-List @("${mig}0099_x.sql"); $l.Statuses[-1] = 'added'; $l }
$migClash = Get-MigrationClashes $migBig
Check ($migClash.Count -eq 1 -and $migClash[0].Number -eq '0099' -and $migClash[0].PRs -match '#2509') "a migration added at position 110 clashes with another PR's (got $(@($migClash | ForEach-Object { "$($_.Number) $($_.PRs)" }) -join '; '))"
$migMod = Big-Data @((Big-Pr 2511 110), (Big-Pr 2512 100))
$migMod.data.repository | Add-Member -NotePropertyName mainMigrations -NotePropertyValue ([pscustomobject]@{ entries = @([pscustomobject]@{ name = '0098_a.sql' }) })
$migMod.data.repository.pullRequests.nodes[1].files.nodes = @([pscustomobject]@{ path = "${mig}0099_y.sql"; changeType = 'ADDED' })
Expand-PrFiles $migMod { param($pr) Full-List @("${mig}0098_a.sql") }
Check ((Get-MigrationClashes $migMod).Count -eq 0) 'a modified migration at position 110 is not a new one (status maps to MODIFIED)'

# #2441: a dispatched run's ci-ok is not in the rollup; for a ready PR with none there, the head's own check runs are read.
$dispGreen = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; startedAt = '2026-11-28T19:00:00Z'; completedAt = '2026-11-28T19:10:00Z'; detailsUrl = 'https://github.com/o/n/actions/runs/900/job/1'; workflowName = '' })
$headCalls = [System.Collections.Generic.List[string]]::new()
$dispData = Big-Data @((New-Pr 2601 -Checks @(@{ name = 'lint'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/901/job/1' })), (New-Pr 2602 -Draft $true -Checks @(@{ name = 'lint'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/901/job/1' })), (New-Pr 2603))
$dispRows = Get-SweepRows $dispData $now { param($pr) [bool]$pr.clearedAtHead } { param($pr) [bool]$pr.qaPassedAtHead } $null $null { param($sha) $headCalls.Add($sha); $dispGreen }
Check ((@($dispRows | Where-Object { $_.PR -eq 2601 })[0].CI) -eq 'green') "a dispatched green ci-ok shows CI green, not none (got '$((@($dispRows | Where-Object { $_.PR -eq 2601 })[0].CI))')"
Check ((@($dispRows | Where-Object { $_.PR -eq 2602 })[0].CI) -ne 'green') 'a draft PR is not asked for a dispatched run'
Check ($headCalls.Count -eq 1) "only a ready PR with no ci-ok in the rollup is asked (got $($headCalls.Count) calls)"
$dispRed = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; startedAt = '2026-11-28T19:00:00Z'; completedAt = '2026-11-28T19:10:00Z'; detailsUrl = 'https://github.com/o/n/actions/runs/902/job/1'; workflowName = '' })
$redRows = Get-SweepRows (Big-Data @((New-Pr 2604 -Checks @(@{ name = 'lint'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/903/job/1' })))) $now { param($pr) $false } { param($pr) $false } $null $null { param($sha) $dispRed }
Check ($redRows[0].CI -eq 'red') "a dispatched red ci-ok shows CI red (got '$($redRows[0].CI)')"
$failRows = Get-SweepRows (Big-Data @((New-Pr 2605 -Checks @(@{ name = 'lint'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/903/job/1' })))) $now { param($pr) $false } { param($pr) $false } $null $null { param($sha) $null }
Check ($failRows[0].CI -eq 'running') "a failed read of the head's runs leaves the rollup's view (got '$($failRows[0].CI)')"
# A red rollup ci-ok stays red even with a newer green dispatched run, and the head runs aren't read (review of #2445).
$oldRed = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; startedAt = '2026-11-28T18:00:00Z'; completedAt = '2026-11-28T18:10:00Z'; detailsUrl = 'https://github.com/o/n/actions/runs/910/job/1' })
$redCalls = 0
$newerRows = Get-SweepRows (Big-Data @((New-Pr 2606 -Checks $oldRed))) $now { param($pr) $false } { param($pr) $false } $null $null { param($sha) $script:redCalls++; $dispGreen }
Check ($newerRows[0].CI -eq 'red' -and $redCalls -eq 0) "a rollup ci-ok decides alone: red stays red, no head-run read (got '$($newerRows[0].CI)', $redCalls calls)"

# FLAKY REPEAT (#2553): the 7-day ledger over passed-after-fail hits, queue ejections and failed main pushes.
$rpT = 'a-bin sync::tests::rep_one'
$rpLog = "        FAIL [   1.0s] a-bin sync::tests::rep_one"
function New-RpFix([array] $Runs, [array] $Failed, $Jobs, $Logs, $Issues = @{}) {
    ConvertTo-FlFixture @{ flakyRuns = $Runs; flakyFailedRuns = $Failed; flakyJobs = $Jobs; flakyLogs = $Logs; flakyIssues = $Issues }
}
function Get-RpRows($Fix, $State = $null, $Now = $flNow) {
    if (-not $State) { $State = Read-FlakyState '' }
    $io = New-FlakyFixtureIo $Fix
    $fr = Get-FlakeTestRows $io $State $Now
    $rp = Get-FlakyRepeatRows $io $State $Now @($fr.Rows)
    Optimize-FlakyState $State $Now
    return $rp
}
$rpQ = { param($id, $pr, $at = '2026-12-12T09:00:00Z') New-FlRun $id 'failure' 'merge_group' ('b' * 40) $at 1 "gh-readonly-queue/main/pr-$pr-abc123" }
$rpJobs = @{ '100/1' = @((New-FlJob 1001)); '200/1' = @((New-FlJob 2001)); '250/1' = @((New-FlJob 2501)); '300/1' = @((New-FlJob 3001)) }
$rpLogs = @{ '1001' = $rpLog; '2001' = $rpLog; '2501' = $rpLog; '3001' = $rpLog }
# (1) a queue ejection for PR 5 and a passed-after-fail run for PR 6: one row, 2 hits, newest last
$rp1 = Get-RpRows (New-RpFix @((& $rpQ 200 5 '2026-12-12T08:00:00Z'), (New-FlRun 100 'success' 'pull_request' ('a' * 40) '2026-12-12T10:30:00Z' 2 'feature' 6)) @() $rpJobs $rpLogs)
Check (@($rp1.Rows).Count -eq 1 -and $rp1.Rows[0].hits -eq 2 -and $rp1.Rows[0].flagged -and $rp1.Rows[0].text -eq "FLAKY REPEAT $rpT  2 hits in 7 days: PR #5 (queue, run 200), PR #6 (re-run, run 100)  UNFILED") "FLAKY REPEAT: a queue ejection and a re-run pass on two PRs give one UNFILED row (got '$(@($rp1.Rows).text)')"
# (2) both shards of one run: one count
$rpShard = @{ '200/1' = @((New-FlJob 2001 'windows (1/2)'), (New-FlJob 2002 'windows (2/2)')) }
$rp2 = Get-RpRows (New-RpFix @((& $rpQ 200 5)) @() $rpShard @{ '2001' = $rpLog; '2002' = $rpLog })
Check (@($rp2.Rows).Count -eq 0) 'FLAKY REPEAT: the shards of one run count once'
# (3) one PR ejected twice: one count
$rpTwice = @{ '200/1' = @((New-FlJob 2001)); '201/1' = @((New-FlJob 2011)) }
$rp3 = Get-RpRows (New-RpFix @((& $rpQ 200 5), (& $rpQ 201 5 '2026-12-12T09:30:00Z')) @() $rpTwice @{ '2001' = $rpLog; '2011' = $rpLog })
Check (@($rp3.Rows).Count -eq 0) 'FLAKY REPEAT: one PR ejected twice counts once'
# (4) a failed main push and a queue run name main and the PR
$rpMain = New-FlRun 300 'failure' 'push' ('9' * 40) '2026-12-12T07:00:00Z' 1 'main'
$rp4 = Get-RpRows (New-RpFix @($rpMain, (& $rpQ 200 5)) @() $rpJobs $rpLogs)
Check (@($rp4.Rows).Count -eq 1 -and $rp4.Rows[0].text -match 'main \(run 300\), PR #5 \(queue, run 200\)' ) "FLAKY REPEAT: a main push and a queue run name main and the PR (got '$(@($rp4.Rows).text)')"
# a branch outside the queue format is unknown, a push on another branch is no hit
$rp4b = Get-RpRows (New-RpFix @($rpMain, (New-FlRun 200 'failure' 'merge_group' ('b' * 40) '2026-12-12T09:00:00Z' 1 'evil/branch'), (New-FlRun 250 'failure' 'push' ('8' * 40) '2026-12-12T09:10:00Z' 1 'topic')) @() $rpJobs $rpLogs)
Check (@($rp4b.Rows).Count -eq 1 -and $rp4b.Rows[0].text -match 'PR unknown \(queue, run 200\)' -and $rp4b.Rows[0].text -notmatch 'run 250') 'FLAKY REPEAT: a branch not in the queue format is PR unknown; a push to another branch is no hit'
# (5) the window: 8 days old dropped, 6 days 23 h counts, exactly 7 days counts
$rpOld = @((& $rpQ 200 5 '2026-12-04T12:00:00Z'), (& $rpQ 250 7 '2026-12-05T13:00:00Z'), (& $rpQ 300 8 '2026-12-05T12:00:00Z'))
$rp5 = Get-RpRows (New-RpFix @() $rpOld $rpJobs $rpLogs)
Check (@($rp5.Rows).Count -eq 1 -and $rp5.Rows[0].hits -eq 2 -and $rp5.Rows[0].text -match 'PR #7' -and $rp5.Rows[0].text -match 'PR #8' -and $rp5.Rows[0].text -notmatch 'PR #5') "FLAKY REPEAT: an 8-day-old hit is dropped, 6 d 23 h and exactly 7 d count (got '$(@($rp5.Rows).text)')"
# (6) the issue states
$rpTwo = @((& $rpQ 200 5 '2026-12-12T08:00:00Z'), (& $rpQ 250 6 '2026-12-12T09:00:00Z'))
function Get-RpIssueRow($Found) { @((Get-RpRows (New-RpFix $rpTwo @() $rpJobs $rpLogs @{ rep_one = $Found })).Rows)[0] }
$m = Get-RpIssueRow @(@{ number = 50; title = 'Flaky: sync::tests::rep_one'; state = 'OPEN'; authorAssociation = 'MEMBER' })
Check ($m.issue -eq 50 -and -not $m.flagged -and $m.text -match 'filed #50$') 'FLAKY REPEAT: an open Flaky: issue files it, no flag'
$m = Get-RpIssueRow @(@{ number = 51; title = 'Flaky: rep_one'; state = 'OPEN'; authorAssociation = 'NONE' })
Check ($m.flagged -and $m.text -match 'UNFILED$') 'FLAKY REPEAT: an outside author never files it'
$m = Get-RpIssueRow @(@{ number = 53; title = 'Flaky: rep_one'; state = 'CLOSED'; authorAssociation = 'OWNER'; closedAt = '2026-12-12T08:30:00Z' })
Check ($m.flagged -and $m.text -match 'filed #53 \(closed: flaked again\)$') 'FLAKY REPEAT: closed before the newest hit is flagged flaked again'
$m = Get-RpIssueRow @(@{ number = 54; title = 'Flaky: rep_one'; state = 'CLOSED'; authorAssociation = 'OWNER'; closedAt = '2026-12-12T11:00:00Z' })
Check (-not $m.flagged -and $m.text -match 'closed since') 'FLAKY REPEAT: closed after the newest hit counts as fixed'
# (7) an Install toolchain failure and a cancel are no hit
$rpNo = @{ '200/1' = @((New-FlJob 2001 'test' 'Install toolchain')); '250/1' = @((New-FlJob 2501 'test' 'Run cargo xtask ci --strict --only test' 'cancelled')) }
$rp7 = Get-RpRows (New-RpFix @((& $rpQ 200 5), (& $rpQ 250 6)) @() $rpNo $rpLogs)
Check (@($rp7.Rows).Count -eq 0) 'FLAKY REPEAT: an Install toolchain failure or a cancel is no hit'
# a failure with no name in the log: no row
$rp7b = Get-RpRows (New-RpFix @((& $rpQ 200 5), (& $rpQ 250 6)) @() $rpJobs @{ '2001' = 'no test here'; '2501' = 'none' })
Check (@($rp7b.Rows).Count -eq 0) 'FLAKY REPEAT: a log with no test name gives no row'
# (8) readers that return $null: a note, no row, no throw
$io8 = New-FlakyFixtureIo (New-RpFix @() @() @{} @{})
$io8.FailedRuns = { $null }
$rp8 = Get-FlakyRepeatRows $io8 (Read-FlakyState '') $flNow @()
Check (@($rp8.Rows).Count -eq 0 -and ($rp8.Notes -join ' ') -match 'flaky repeat: .*could not be read') 'FLAKY REPEAT: an unreadable failed-run list is a note, no row, no error'
$io8b = New-FlakyFixtureIo (New-RpFix @((& $rpQ 200 5)) @() @{} @{})
$io8b.Jobs = { $null }
$st8 = Read-FlakyState ''; $st8.listing = @{ at = $flNow.ToString('o'); runs = @((& $rpQ 200 5)); capped = $false }
$rp8b = Get-FlakyRepeatRows $io8b $st8 $flNow @()
Check (@($rp8b.Rows).Count -eq 0 -and ($rp8b.Notes -join ' ') -match 'flaky repeat: .*1 failed run') 'FLAKY REPEAT: an unreadable jobs list is a note and no hit'
$cap = New-FlakyFixtureIo (ConvertTo-FlFixture @{ flakyFailedRuns = @(); flakyFailedCapped = $true })
Check ((Get-FlakyRepeatRows $cap (Read-FlakyState '') $flNow @()).Notes -contains 'flaky repeat: listing capped') 'FLAKY REPEAT: a capped listing is noted'
# the ledger is filled once: a second call does not read the failed-run list again
$stF = Read-FlakyState ''
$cnt = New-FlCounter (New-FlakyFixtureIo (New-RpFix @() @() @{} @{}))
$null = Get-FlakyRepeatRows $cnt.Io $stF $flNow @()
$n1 = $cnt.Count.n
$null = Get-FlakyRepeatRows $cnt.Io $stF $flNow.AddMinutes(11) @()
Check ($n1 -eq 1 -and $cnt.Count.n -eq 1) "FLAKY REPEAT: an empty ledger is filled once (calls $n1 then $($cnt.Count.n))"
# (9) the ledger survives Save/Read, a corrupt file starts empty
$rpFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-rep-$PID.json"
try {
    $stS = Read-FlakyState ''
    $null = Get-RpRows (New-RpFix @((& $rpQ 200 5), (& $rpQ 250 6 '2026-12-12T09:30:00Z')) @() $rpJobs $rpLogs) $stS
    Save-FlakyState $rpFile $stS
    $back = Read-FlakyState $rpFile
    Check (@($back.hits).Count -eq 2 -and $back.hits[0].test -eq $rpT) 'FLAKY REPEAT: the ledger survives Save-FlakyState and Read-FlakyState'
    $cntB = New-FlCounter (New-FlakyFixtureIo (New-RpFix @() @() @{} @{}))
    $rpBack = Get-FlakyRepeatRows $cntB.Io $back $flNow.AddMinutes(1) @()
    Check (@($rpBack.Rows).Count -eq 1 -and $cntB.Count.n -eq 0) 'FLAKY REPEAT: a stored ledger gives the row with no call'
    Set-Content -LiteralPath $rpFile -Value '{ not json'
    Check (@((Read-FlakyState $rpFile).hits).Count -eq 0) 'FLAKY REPEAT: a corrupt cache starts with an empty ledger'
} finally { Remove-Item -LiteralPath $rpFile -ErrorAction SilentlyContinue }
# a name with ANSI escapes is printed sanitised
$rp9 = Get-RpRows (New-RpFix @((& $rpQ 200 5), (& $rpQ 250 6)) @() $rpJobs @{ '2001' = "        FAIL [   1.0s] a-bin $esc[31mansi_t$esc[0m"; '2501' = "        FAIL [   1.0s] a-bin ansi_t" })
Check (@($rp9.Rows).Count -eq 1 -and $rp9.Rows[0].text -notmatch [char]27) 'FLAKY REPEAT: a name with ANSI escapes is sanitised and still counts'
# the live reader asks for failed runs of the last 7 days
$frCalls = New-Object System.Collections.Generic.List[object]
$frGh = { param($a) $frCalls.Add($a); '{"total_count":1,"workflow_runs":[{"id":5,"run_attempt":1,"conclusion":"failure","event":"merge_group","head_sha":"x","head_branch":"gh-readonly-queue/main/pr-5-ab","created_at":"2026-12-12T09:00:00Z"}]}' }.GetNewClosure()
$frRes = & (New-FlakyLiveIo $frGh 'o/n' $flNow).FailedRuns
$frQ = [uri]::UnescapeDataString("$($frCalls[0][1])")
Check (@($frRes.Runs).Count -eq 2 -and $frQ -match 'event=merge_group' -and $frQ -match 'created=>=2026-12-05T12:00:00Z') "FLAKY REPEAT: the live reader lists failed runs since 7 days ago (got '$frQ')"
# (10) end to end: -Out json has flakyRepeat, exit 1 only for a flagged row
$rpDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-rep-e2e-$PID"
New-Item -ItemType Directory -Force $rpDir | Out-Null
try {
    foreach ($case in @(@{ Name = 'open'; Issues = @{ rep_one = @(@{ number = 50; title = 'Flaky: rep_one'; state = 'OPEN'; authorAssociation = 'MEMBER' }) }; Exit = 0; Flagged = $false }, @{ Name = 'none'; Issues = @{}; Exit = 1; Flagged = $true })) {
        $fx = @{ data = @{ repository = @{ pullRequests = @{ nodes = @() } } }
            flakyRuns = @((& $rpQ 200 5 '2026-12-12T08:00:00Z'), (& $rpQ 250 6 '2026-12-12T09:00:00Z')); flakyJobs = $rpJobs; flakyLogs = $rpLogs; flakyIssues = $case.Issues } | ConvertTo-Json -Depth 12
        $fxFile = Join-Path $rpDir "$($case.Name).json"
        Set-Content -LiteralPath $fxFile -Encoding utf8 -Value $fx
        $o = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $fxFile -Out json -Now '2026-12-12T12:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory -NoAlerts 2>$null) -join "`n"
        $code = $LASTEXITCODE
        $j = $o | ConvertFrom-Json
        Check (@($j.flakyRepeat).Count -eq 1 -and $j.flakyRepeat[0].flagged -eq $case.Flagged -and $j.flakyRepeat[0].hits -eq 2) "FLAKY REPEAT: -Out json has flakyRepeat ($($case.Name))"
        $t = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $fxFile -Now '2026-12-12T12:00:00Z' -NoBoard -NoBus -NoHeavy -NoMemory -NoAlerts 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq $case.Exit -and $t -match 'FLAKY REPEAT' -and $t -match '\d+ repeat flake\(s\) to file') "FLAKY REPEAT: the table prints the block and exit is $($case.Exit) ($($case.Name)): exit $LASTEXITCODE"
    }
} finally { Remove-Item -Recurse -Force -LiteralPath $rpDir -ErrorAction SilentlyContinue }


# Review of #2568: a cancelled queue ejection counts; a failed fill is retried; the fill is capped; unknown counts once.
$rpCanc = @((New-FlRun 200 'cancelled' 'merge_group' ('b' * 40) '2026-12-12T08:00:00Z' 1 'gh-readonly-queue/main/pr-5-abc123'), (New-FlRun 250 'cancelled' 'merge_group' ('b' * 40) '2026-12-12T09:00:00Z' 1 'gh-readonly-queue/main/pr-6-abc123'))
$rpC1 = Get-RpRows (New-RpFix $rpCanc @() $rpJobs $rpLogs)
Check (@($rpC1.Rows).Count -eq 1 -and $rpC1.Rows[0].hits -eq 2) 'FLAKY REPEAT: two cancelled merge_group runs whose test step failed count'
$rpC2 = Get-RpRows (New-RpFix $rpCanc @() @{ '200/1' = @((New-FlJob 2001 'test' 'Run cargo xtask ci --strict --only test' 'cancelled')); '250/1' = @((New-FlJob 2501 'test' 'Run cargo xtask ci --strict --only test' 'cancelled')) } $rpLogs)
Check (@($rpC2.Rows).Count -eq 0) 'FLAKY REPEAT: a merge_group run that was only cancelled is no hit'
$rpC3 = Get-RpRows (New-RpFix @() $rpCanc $rpJobs $rpLogs)
Check (@($rpC3.Rows).Count -eq 1) 'FLAKY REPEAT: the 7-day fill counts cancelled runs too'
$frG = New-Object System.Collections.Generic.List[object]
$frGh2 = { param($a) $frG.Add($a); '{"total_count":0,"workflow_runs":[]}' }.GetNewClosure()
$null = & (New-FlakyLiveIo $frGh2 'o/n' $flNow).FailedRuns
Check (-not ("$($frG | ForEach-Object { $_[1] })" -match 'status=') -and "$($frG | ForEach-Object { $_[1] })" -match 'event=merge_group' -and "$($frG | ForEach-Object { $_[1] })" -match 'event=push&branch=main') 'FLAKY REPEAT: the live fill lists the queue and main runs by event, with no status filter'
# a failed fill is retried even when the 24 h listing already filled the ledger
$stR = Read-FlakyState ''
$stR.listing = @{ at = $flNow.ToString('o'); runs = @((& $rpQ 200 5 '2026-12-12T08:00:00Z')); capped = $false }
$ioR = New-FlakyFixtureIo (New-RpFix @() @((& $rpQ 250 6 '2026-12-10T09:00:00Z')) $rpJobs $rpLogs)
$good = $ioR.FailedRuns; $ioR.FailedRuns = { $null }
$null = Get-FlakyRepeatRows $ioR $stR $flNow @()
Check (@($stR.hits).Count -eq 1 -and -not $stR.repeatFilledAt) 'FLAKY REPEAT: a failed fill leaves the ledger with the 24 h hit and no filled mark'
$ioR.FailedRuns = $good
$rpR = Get-FlakyRepeatRows $ioR $stR $flNow.AddMinutes(11) @()
Check (@($rpR.Rows).Count -eq 1 -and $stR.repeatFilledAt) 'FLAKY REPEAT: the fill is retried while the ledger already has hits'
# a fill that could not read a run's jobs is not marked done
$ioB = New-FlakyFixtureIo (New-RpFix @() @((& $rpQ 250 6 '2026-12-10T09:00:00Z')) @{} @{})
$stB = Read-FlakyState ''
$null = Get-FlakyRepeatRows $ioB $stB $flNow @()
Check (-not $stB.repeatFilledAt) 'FLAKY REPEAT: a fill with an unreadable run is not marked done'
# the fill reads at most 40 runs per sweep and goes on in the next
$many = @(1..50 | ForEach-Object { New-FlRun (1000 + $_) 'cancelled' 'merge_group' ('b' * 40) '2026-12-11T09:00:00Z' 1 "gh-readonly-queue/main/pr-$_-abc" })
$manyJobs = @{}; foreach ($i in 1..50) { $manyJobs["$(1000 + $i)/1"] = @((New-FlJob (5000 + $i))) }
$manyLogs = @{}; foreach ($i in 1..50) { $manyLogs["$(5000 + $i)"] = $rpLog }
$cm = New-FlCounter (New-FlakyFixtureIo (New-RpFix @() $many $manyJobs $manyLogs))
$stM = Read-FlakyState ''
$rm = Get-FlakyRepeatRows $cm.Io $stM $flNow @()
$jobCalls1 = $cm.Count.n
Check (-not $stM.repeatFilledAt -and ($rm.Notes -join ' ') -match 'goes on in the next sweep' -and $stM.jobs.Count -eq 40) "FLAKY REPEAT: the fill reads 40 runs per sweep (read $($stM.jobs.Count))"
$null = Get-FlakyRepeatRows $cm.Io $stM $flNow.AddMinutes(1) @()
Check ($stM.repeatFilledAt -and $stM.jobs.Count -eq 50) 'FLAKY REPEAT: the next sweep finishes the fill'
# hits with no PR number count once together
$rpU = Get-RpRows (New-RpFix @((New-FlRun 200 'cancelled' 'merge_group' ('b' * 40) '2026-12-12T08:00:00Z' 1 'x/y'), (New-FlRun 250 'cancelled' 'merge_group' ('b' * 40) '2026-12-12T09:00:00Z' 1 'x/z')) @() $rpJobs $rpLogs)
Check (@($rpU.Rows).Count -eq 0) 'FLAKY REPEAT: hits with no PR number are one count'

# #2531: a rollup ci-ok counts only from ci.yml, as merge.ps1 reads it; a failed lookup is not green.
$wfPaths = @{ '920' = '.github/workflows/evil.yml'; '921' = '.github/workflows/ci.yml' }
$wfOf = { param($runs) Select-CiWorkflowRuns 'o/n' $runs $script:wfCache }
$script:wfCache = @{}
function Wf-Ci([string] $Id) { @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; startedAt = '2026-11-28T19:00:00Z'; completedAt = '2026-11-28T19:10:00Z'; detailsUrl = "https://github.com/o/n/actions/runs/$Id/job/1"; workflowName = '' }) }
function Invoke-Gh([string[]] $Arguments) { if ("$($Arguments -join ' ')" -match 'actions/runs/(\d+)') { return $wfPaths[$Matches[1]] }; return $null }
$evilRows = Get-SweepRows (Big-Data @((New-Pr 2610 -Checks (Wf-Ci '920')))) $now { param($pr) $false } { param($pr) $false } $null $null $null $wfOf
Check ($evilRows[0].CI -ne 'green') "a rollup ci-ok from another workflow is not green (got '$($evilRows[0].CI)')"
$okRows = Get-SweepRows (Big-Data @((New-Pr 2611 -Checks (Wf-Ci '921')))) $now { param($pr) $false } { param($pr) $false } $null $null $null $wfOf
Check ($okRows[0].CI -eq 'green') "a rollup ci-ok from ci.yml is green (got '$($okRows[0].CI)')"
$wfPaths = @{}
$script:wfCache = @{}
$noRows = Get-SweepRows (Big-Data @((New-Pr 2612 -Checks (Wf-Ci '921')))) $now { param($pr) $false } { param($pr) $false } $null $null $null $wfOf
Check ($noRows[0].CI -ne 'green') "a failed run lookup is not green (got '$($noRows[0].CI)')"
$wfHeadCalls = 0
$noRows2 = Get-SweepRows (Big-Data @((New-Pr 2613 -Checks (Wf-Ci '921')))) $now { param($pr) $false } { param($pr) $false } $null $null { param($sha) $script:wfHeadCalls++; Wf-Ci '921' } $wfOf
Check ($noRows2[0].CI -ne 'green' -and $wfHeadCalls -eq 0) "a failed run lookup doesn't fall back to the head's dispatched runs (got '$($noRows2[0].CI)', $wfHeadCalls calls)"
# #2686: OVERLAP. Two cleared fleet PRs on one source file: the newer is the row, naming "#older, #newer".
function Ov-Rows($Prs) {
    $d = Big-Data $Prs
    $r = Get-SweepRows $d $now { param($pr) if ($pr.clearedAt) { [datetime]$pr.clearedAt } else { [bool]$pr.clearedAtHead } } { param($pr) $true }
    @(Get-OverlapRows $d $r $now)
}
$ovAt = '2026-11-28T18:00:00Z'
$ov = @(Ov-Rows @((New-Pr 3001 -Files @('ffi/src/sync.rs') -ClearedAt $ovAt), (New-Pr 3002 -Files @('ffi/src/sync.rs', 'docs/a.md') -ClearedAt $ovAt)))
Check ($ov.Count -eq 1 -and $ov[0].Number -eq '#3002' -and $ov[0].PRs -eq '#3001, #3002' -and $ov[0].Detail -match 'ffi/src/sync\.rs') "two cleared PRs on one .rs give one row naming the newer (got $(@($ov | ForEach-Object { "$($_.Number) $($_.PRs)" }) -join '; '))"
$ov3 = @(Ov-Rows @((New-Pr 3011 -Files @('a/x.rs') -ClearedAt $ovAt), (New-Pr 3012 -Files @('a/x.rs') -ClearedAt $ovAt), (New-Pr 3013 -Files @('a/x.rs') -ClearedAt $ovAt)))
Check ((@($ov3 | ForEach-Object { $_.PRs }) -join ' | ') -eq '#3011, #3012 | #3011, #3013') "three on one file: both rows name the oldest (got $(@($ov3 | ForEach-Object { $_.PRs }) -join ' | '))"
Check ((Ov-Rows @((New-Pr 3021 -Files @('Cargo.lock', 'x.md') -ClearedAt $ovAt), (New-Pr 3022 -Files @('Cargo.lock', 'x.md') -ClearedAt $ovAt))).Count -eq 0) 'only Cargo.lock and a .md in common: no row'
Check ((Ov-Rows @((New-Pr 3031 -Files @('a/x.rs') -ClearedAt $ovAt), (New-Pr 3032 -Files @('a/x.rs')))).Count -eq 0) 'an uncleared PR is no candidate'
Check ((Ov-Rows @((New-Pr 3041 -Files @('a/x.rs') -ClearedAt $ovAt -Draft $true), (New-Pr 3042 -Files @('a/x.rs') -ClearedAt $ovAt))).Count -eq 0) 'a draft holds nobody'
Check ((Ov-Rows @((New-Pr 3051 -Files @('a/x.rs') -ClearedAt $ovAt -Labels @('fleet', 'hold')), (New-Pr 3052 -Files @('a/x.rs') -ClearedAt $ovAt))).Count -eq 0) 'a PR with hold holds nobody'
Check ((Ov-Rows @((New-Pr 3061 -Files @('a/x.rs') -ClearedAt $ovAt -Queue @{ state = 'QUEUED' }), (New-Pr 3062 -Files @('a/x.rs') -ClearedAt $ovAt))).Count -eq 0) 'a queued PR is the #2361 rule, not an OVERLAP row'
Check ((Ov-Rows @((New-Pr 3071 -Files @('a/x.rs') -ClearedAt '2026-11-26T18:00:00Z'), (New-Pr 3072 -Files @('a/x.rs') -ClearedAt $ovAt))).Count -eq 0) 'a PR cleared over 24 hours ago holds nobody'
$cutOv = Big-Data @((Big-Pr 3081 110), (Big-Pr 3082 100))
foreach ($c in $cutOv.data.repository.pullRequests.nodes) { $c.clearedAt = $ovAt }
Expand-PrFiles $cutOv { param($pr) $null }
$cutRowsOv = Get-SweepRows $cutOv $now { param($pr) [datetime]$pr.clearedAt } { param($pr) $true }
Check (@(Get-OverlapRows $cutOv $cutRowsOv $now).Count -eq 0) 'a PR in FILES CUT SHORT is skipped: its two lists share core/f1.rs and no row is claimed'
# End to end: the table is printed with the row, and is absent without one.
$ovFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-overlap-$PID.json"
try {
    foreach ($case in @(@{ Files = 'ffi/src/sync.rs'; Want = $true }, @{ Files = 'ffi/src/other.rs'; Want = $false })) {
        Big-Data @((New-Pr 3091 -Files @('ffi/src/sync.rs') -ClearedAt $ovAt), (New-Pr 3092 -Files @($case.Files) -ClearedAt $ovAt)) | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 $ovFile
        $ovOut = (& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $ovFile -NoBoard -NoBus -NoDisk -Now '2026-11-28T19:30:00Z') -join "`n"
        $has = $ovOut -match 'OVERLAP \(two cleared PRs change the same source file; the newer waits, #2686\):' -and $ovOut -match '#3092\s+#3091, #3092'
        Check ($has -eq $case.Want -and ($case.Want -or $ovOut -notmatch 'OVERLAP')) "the OVERLAP table is printed only for a pair on one file ($($case.Files); got $has):`n$ovOut"
        # Review of #2703: the held newer PR is waiting, not ready: no READY-TO-QUEUE or UNQUEUED for it, a wait on the older one.
        $row92 = @($ovOut -split "`n" | Where-Object { $_ -match '^\s*3092\s' }) -join ' '
        $held = $row92 -match 'overlap \(#3091\)' -and $row92 -notmatch 'READY-TO-QUEUE|UNQUEUED'
        Check ($held -eq $case.Want -and ($case.Want -or $row92 -match 'READY-TO-QUEUE')) "the newer PR of an OVERLAP row is not flagged READY-TO-QUEUE/UNQUEUED ($($case.Files)): $row92"
    }
} finally { Remove-Item -LiteralPath $ovFile -Force -ErrorAction SilentlyContinue }
# #2859: GitHub refuses a query whose estimated node count (the nested first:/last: sizes multiplied, summed over every
# connection) is over its limit; the one query for 100 open PRs was, so the sweep exited 2 on every run. This estimate
# is a lower bound of GitHub's (the old query scored 266,887 here and was refused at its 500,000), so each request must
# stay under 150,000 here: far from the limit, with room for the repo to grow.
function Get-NodeEstimate([string] $Query) {
    $q = [regex]::Replace($Query, '(?m)^\s*#.*$', '')
    $q = [regex]::Replace($q, 'orderBy:\s*\{[^}]*\}', '')
    $stack = [System.Collections.Generic.Stack[long]]::new()
    $cur = [long]1; $pending = [long]1; $total = [long]0
    foreach ($m in [regex]::Matches($q, '\{|\}|\b(?:first|last):\s*(\d+)')) {
        if ($m.Value -eq '{') { $stack.Push($cur); $cur = $cur * $pending; $total += $cur; $pending = 1 }
        elseif ($m.Value -eq '}') { $cur = $stack.Pop(); $pending = 1 }
        else { $pending = [long]$m.Groups[1].Value }
    }
    $total
}
$sweepQueries = [ordered]@{ main = $query; prPage = $prPageQuery; readyPage = $readyPageQuery; boardPage = $boardPageQuery; numberedBoard = $numberedBoardQuery }
foreach ($k in $sweepQueries.Keys) {
    $est = Get-NodeEstimate $sweepQueries[$k]
    Check ($est -gt 0 -and $est -lt 150000) "#2859: the $k query's worst-case node estimate stays under 150,000 (got $est)"
}
# The check is not vacuous: the shape that failed (the open PRs, 100 in the main query with the same fields) is over it.
$oldShape = $query.Replace('repository(owner: $o, name: $n) {', 'repository(owner: $o, name: $n) {' + "`n" + $prPageQuery.Substring($prPageQuery.IndexOf('pullRequests(')).Replace("first: $prPageSize,", 'first: 100,').Replace('after: $after, ', '').TrimEnd().TrimEnd('}').TrimEnd().TrimEnd('}'))
Check ((Get-NodeEstimate $oldShape) -gt 150000) "#2859: the old shape of 100 PRs in the main query is over the bound (got $(Get-NodeEstimate $oldShape))"
Check ($query -notmatch 'states: OPEN, first: 100' -and $query -notmatch 'files\(first') '#2859: the main query no longer carries the open PRs'
# Merge-PrPages follows the cursor and sets the PRs on the repository; an unreadable page is a failure.
$prData = [pscustomobject]@{ data = [pscustomobject]@{ repository = [pscustomobject]@{} } }
$prAsked = [System.Collections.Generic.List[string]]::new()
$prOk = Merge-PrPages $prData {
    param($After)
    $prAsked.Add($After)
    if (-not $After) { [pscustomobject]@{ pageInfo = [pscustomobject]@{ hasNextPage = $true; endCursor = 'p1' }; nodes = @([pscustomobject]@{ number = 1 }, [pscustomobject]@{ number = 2 }) } }
    else { [pscustomobject]@{ pageInfo = [pscustomobject]@{ hasNextPage = $false; endCursor = '' }; nodes = @([pscustomobject]@{ number = 3 }) } }
}
Check ($prOk -and (($prData.data.repository.pullRequests.nodes | ForEach-Object { $_.number }) -join ',') -eq '1,2,3' -and ($prAsked -join '|') -eq '|p1') '#2859: open PRs are read page by page by cursor and merged'
$prData2 = [pscustomobject]@{ data = [pscustomobject]@{ repository = [pscustomobject]@{} } }
$n = 0
$prBad = Merge-PrPages $prData2 { param($After) $script:n++; if ($script:n -eq 1) { [pscustomobject]@{ pageInfo = [pscustomobject]@{ hasNextPage = $true; endCursor = 'x' }; nodes = @() } } else { $null } }
Check (-not $prBad) '#2859: a page of PRs that can''t be read fails the read'
Check (-not (Merge-PrPages $prData2 { param($After) $null })) '#2859: no first page fails the read'
Check (-not (Merge-PrPages ([pscustomobject]@{ data = $null }) { param($After) [pscustomobject]@{ pageInfo = $null; nodes = @() } })) '#2859: an answer with no repository fails the read, not throws'
Check ($oldShape -match 'first: 100' -and $oldShape -match 'files\(first: 100\)') '#2859: the old shape was built (it holds the 100 PRs and their files)'

# MERGE-GROUP FAIL (#3191): the failing test of a failed merge-queue run, named from the job log, with one Flaky: issue.
# The expected texts are literals from the captured #3186 log (run 52234089879, PR 3170, job windows (4/4)), not the parser's output.
$mgLog = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot 'fixtures/merge-group-fail/windows-4-4.log'))
$mgNow = [datetime]::Parse('2026-12-28T08:00:00Z').ToUniversalTime()
$mgTest = 'mailcrane-ffi sync::prefetch_tests::indexing_text_for_query_follows_the_folder_the_run_covers'
$mgSeg = 'indexing_text_for_query_follows_the_folder_the_run_covers'
$mgLink = 'https://github.com/mailcrane/mailcrane/actions/runs/52234089879'
$mgBranch = 'gh-readonly-queue/main/pr-3170-a974280bd2aaa670295dfd7c9150620c0a066b32'
$mgRun = { param($id = 52234089879, $conclusion = 'cancelled', $branch = $mgBranch, $attempt = 1, $event = 'merge_group')
    New-FlRun $id $conclusion $event ('a' * 40) '2026-12-28T05:50:00Z' $attempt $branch }
# The real run's jobs: windows (4/4) failed in its nextest step, the others were cancelled, ci-ok failed.
$mgJobs = @(
    (New-FlJob 161529324608 'windows (4/4)'),
    (New-FlJob 161529324606 'windows (1/4)' 'Run cargo xtask ci --strict --only test' 'cancelled'),
    (New-FlJob 161539412126 'ci-ok' 'Every needed job passed'))
function Invoke-Mg($Fix, $State = $null, $Now = $mgNow, $IoPatch = @{}) {
    if (-not $State) { $State = Read-FlakyState '' }
    $io = New-FlakyFixtureIo (ConvertTo-FlFixture $Fix)
    foreach ($k in $IoPatch.Keys) { $io[$k] = $IoPatch[$k] }
    $null = Get-FlakeTestRows $io $State $Now
    $res = Get-MergeGroupFailRows $io $State $Now 'mailcrane/mailcrane'
    $w = & $io.Writes
    return [pscustomobject]@{ Rows = @($res.Rows); Notes = @($res.Notes); Writes = @($w); State = $State }
}
$mgBase = @{ flakyRuns = @((& $mgRun)); flakyJobs = @{ '52234089879/1' = $mgJobs }; flakyLogs = @{ '161529324608' = $mgLog }; flakyIssues = @{} }

# (1) the real log: one row naming PR 3170, the job and the test; no issue yet, so one is opened.
$mgNames = Get-FlakyTestNames $mgLog
Check (($mgNames -join '|') -eq $mgTest) "MERGE-GROUP FAIL: the real nextest line with its ( 679/1378) counter names the test (got '$($mgNames -join '|')')"
$mg1 = Invoke-Mg $mgBase
Check ($mg1.Rows.Count -eq 1 -and $mg1.Rows[0].text -eq "MERGE-GROUP FAIL PR #3170 windows (4/4): $mgTest  filed #900001 (opened)  $mgLink") "MERGE-GROUP FAIL: the real log gives one row and opens its issue (got '$(@($mg1.Rows).text -join ' | ')')"
Check ($mg1.Writes.Count -eq 1 -and $mg1.Writes[0].Kind -eq 'open' -and $mg1.Writes[0].Title -eq "Flaky: ``$mgTest``" -and (@($mg1.Writes[0].Labels) -join ',') -eq 'bug,fleet' -and $mg1.Writes[0].Body.Contains($mgLink) -and $mg1.Writes[0].Body.Contains('PR 3170') -and $mg1.Writes[0].Body -notmatch '#3170') "MERGE-GROUP FAIL: one Flaky: issue opened, labels bug and fleet, with the run link and no PR link (got $(@($mg1.Writes) | ConvertTo-Json -Compress))"
# Without writes allowed, the row is UNFILED and flagged.
$savedMax = $FlakyMaxWrites; $FlakyMaxWrites = 0
$mg1u = Invoke-Mg $mgBase
$FlakyMaxWrites = $savedMax
Check ($mg1u.Rows.Count -eq 1 -and $mg1u.Rows[0].text -eq "MERGE-GROUP FAIL PR #3170 windows (4/4): $mgTest  UNFILED (issue not filed (limit))  $mgLink" -and $mg1u.Rows[0].flagged -and $mg1u.Writes.Count -eq 0) "MERGE-GROUP FAIL: over the write limit the row is UNFILED and flagged (got '$(@($mg1u.Rows).text)')"
# Idempotent: the same state swept again (and 2 h later, the issue cache gone) writes nothing more.
$mg1b = Invoke-Mg $mgBase $mg1.State $mgNow.AddMinutes(5)
$mg1c = Invoke-Mg $mgBase $mg1.State $mgNow.AddHours(2)
Check ($mg1b.Writes.Count -eq 0 -and $mg1c.Writes.Count -eq 0 -and $mg1b.Rows[0].text -eq "MERGE-GROUP FAIL PR #3170 windows (4/4): $mgTest  filed #900001  $mgLink" -and $mg1c.Rows.Count -eq 1) "MERGE-GROUP FAIL: a second sweep of the same run writes nothing (got $($mg1b.Writes.Count)+$($mg1c.Writes.Count) writes, '$(@($mg1b.Rows).text)')"
# Attempt 2 of the same run, failing the same way: the run was written already.
$mgFix2 = @{ flakyRuns = @((& $mgRun 52234089879 'failure' $mgBranch 2)); flakyJobs = @{ '52234089879/2' = $mgJobs }; flakyLogs = @{ '161529324608' = $mgLog }; flakyIssues = @{} }
$mg1d = Invoke-Mg $mgFix2 $mg1.State $mgNow.AddHours(3)
Check ($mg1d.Writes.Count -eq 0 -and $mg1d.Rows.Count -eq 1 -and $mg1d.Rows[0].attempt -eq 2) 'MERGE-GROUP FAIL: a re-run attempt of the same run adds no second issue or comment'

# (2) an open Flaky: issue by a member names the test: one comment with the run link, and only once.
$mgOpen = @{ $mgSeg = @(@{ number = 3200; title = "Flaky: $mgSeg on Windows"; state = 'OPEN'; authorAssociation = 'MEMBER'; closedAt = $null }) }
$mg2 = Invoke-Mg (Merge-Fl $mgBase @{ flakyIssues = $mgOpen; flakyComments = @{ '3200' = @('first seen in run 1') } })
Check ($mg2.Rows[0].text -eq "MERGE-GROUP FAIL PR #3170 windows (4/4): $mgTest  filed #3200 (run link added)  $mgLink" -and -not $mg2.Rows[0].flagged) "MERGE-GROUP FAIL: an open issue gets the run link (got '$($mg2.Rows[0].text)')"
Check ($mg2.Writes.Count -eq 1 -and $mg2.Writes[0].Kind -eq 'comment' -and $mg2.Writes[0].Number -eq 3200 -and $mg2.Writes[0].Body.Contains($mgLink)) 'MERGE-GROUP FAIL: one comment on the open issue, none opened'
$mg2b = Invoke-Mg (Merge-Fl $mgBase @{ flakyIssues = $mgOpen }) $mg2.State $mgNow.AddHours(2)
Check ($mg2b.Writes.Count -eq 0 -and $mg2b.Rows[0].text -match 'filed #3200  ') 'MERGE-GROUP FAIL: the same run on the next sweep adds no second comment'
$mg2c = Invoke-Mg (Merge-Fl $mgBase @{ flakyIssues = $mgOpen; flakyComments = @{ '3200' = @("seen in $mgLink") } })
Check ($mg2c.Writes.Count -eq 0 -and $mg2c.Rows[0].text -match 'filed #3200  ') 'MERGE-GROUP FAIL: a comment that already has the run link is not repeated (a lost cache)'
# An issue by an outside author doesn't count: a new one is opened.
$mg2d = Invoke-Mg (Merge-Fl $mgBase @{ flakyIssues = @{ $mgSeg = @(@{ number = 3201; title = "Flaky: $mgSeg"; state = 'OPEN'; authorAssociation = 'NONE'; closedAt = $null }) } })
Check ($mg2d.Writes.Count -eq 1 -and $mg2d.Writes[0].Kind -eq 'open') 'MERGE-GROUP FAIL: an outside author''s issue is not the one'

# (3) a closed issue (closed before the run): a new one, linking it, never reopened.
$mg3 = Invoke-Mg (Merge-Fl $mgBase @{ flakyIssues = @{ $mgSeg = @(@{ number = 3100; title = "Flaky: $mgSeg"; state = 'CLOSED'; authorAssociation = 'OWNER'; closedAt = '2026-12-20T00:00:00Z' }) } })
Check ($mg3.Writes.Count -eq 1 -and $mg3.Writes[0].Kind -eq 'open' -and $mg3.Writes[0].Body.Contains('#3100') -and $mg3.Rows[0].text -match 'filed #900001 \(opened\)') "MERGE-GROUP FAIL: a closed issue gets a new one that links it (got $(@($mg3.Writes) | ConvertTo-Json -Compress))"

# (4) two tests in one job: two rows, two issues; one test in test and windows: two rows, one issue.
$mgTwoLog = "        FAIL [   1.0s] a-bin sync::tests::one_a`n        FAIL [   2.0s] ( 2/9) a-bin sync::tests::one_b"
$mg4 = Invoke-Mg @{ flakyRuns = @((& $mgRun 400)); flakyJobs = @{ '400/1' = @((New-FlJob 4001 'test')) }; flakyLogs = @{ '4001' = $mgTwoLog }; flakyIssues = @{} }
Check ($mg4.Rows.Count -eq 2 -and @($mg4.Writes | Where-Object { $_.Kind -eq 'open' }).Count -eq 2 -and (@($mg4.Rows | ForEach-Object { $_.test }) -join '|') -eq 'a-bin sync::tests::one_a|a-bin sync::tests::one_b') "MERGE-GROUP FAIL: two failed tests in one job give two rows and two issues (got $($mg4.Rows.Count) rows, $($mg4.Writes.Count) writes)"
$mgOneLog = '        FAIL [   1.0s] a-bin sync::tests::shared_one'
$mg5 = Invoke-Mg @{ flakyRuns = @((& $mgRun 500)); flakyJobs = @{ '500/1' = @((New-FlJob 5001 'test'), (New-FlJob 5002 'windows (2/4)')) }; flakyLogs = @{ '5001' = $mgOneLog; '5002' = $mgOneLog }; flakyIssues = @{} }
Check ($mg5.Rows.Count -eq 2 -and $mg5.Writes.Count -eq 1 -and (@($mg5.Rows | ForEach-Object { $_.job }) -join '|') -eq 'test|windows (2/4)' -and $mg5.Rows[1].text -match 'filed #900001  ') "MERGE-GROUP FAIL: one test failing in test and windows gives two rows and one issue (got $(@($mg5.Rows).text -join ' | '), $($mg5.Writes.Count) writes)"

# -NoLedger (fixture, dry run): one issue within the sweep still, but nothing made up is kept in the cache.
$mg5nState = Read-FlakyState ''
$mg5nIo = New-FlakyFixtureIo (ConvertTo-FlFixture @{ flakyRuns = @((& $mgRun 500)); flakyJobs = @{ '500/1' = @((New-FlJob 5001 'test'), (New-FlJob 5002 'windows (2/4)')) }; flakyLogs = @{ '5001' = $mgOneLog; '5002' = $mgOneLog }; flakyIssues = @{} })
$null = Get-FlakeTestRows $mg5nIo $mg5nState $mgNow
$mg5n = Get-MergeGroupFailRows $mg5nIo $mg5nState $mgNow 'mailcrane/mailcrane' -NoLedger
$mg5nW = & $mg5nIo.Writes
Check (@($mg5n.Rows).Count -eq 2 -and @($mg5nW).Count -eq 1 -and $mg5nState.mgWritten.Count -eq 0 -and -not $mg5nState.issues['shared_one'].found) "MERGE-GROUP FAIL: -NoLedger writes once per test but keeps no write or made-up issue in the cache (got $(@($mg5nW).Count) writes, $($mg5nState.mgWritten.Count) ledger)"

# (5) an Install toolchain failure, a run only cancelled, a successful one and a pull_request run: no row.
$mg6 = Invoke-Mg @{ flakyRuns = @((& $mgRun 600 'failure'), (& $mgRun 601 'cancelled'), (& $mgRun 602 'success'), (& $mgRun 603 'failure' 'feature' 1 'pull_request'))
    flakyJobs = @{ '600/1' = @((New-FlJob 6001 'test' 'Install toolchain')); '601/1' = @((New-FlJob 6011 'test' 'Run cargo xtask ci --strict --only test' 'cancelled')); '602/1' = @((New-FlJob 6021)); '603/1' = @((New-FlJob 6031)) }
    flakyLogs = @{ '6001' = $mgOneLog; '6011' = $mgOneLog; '6021' = $mgOneLog; '6031' = $mgOneLog }; flakyIssues = @{} }
Check ($mg6.Rows.Count -eq 0 -and $mg6.Writes.Count -eq 0) "MERGE-GROUP FAIL: a non-test step, a plain cancel, a pass and a PR run give no row (got '$(@($mg6.Rows).text -join ' | ')')"

# (6) no test name in the log: a row that says so, no issue.
$mg7 = Invoke-Mg @{ flakyRuns = @((& $mgRun 700 'failure')); flakyJobs = @{ '700/1' = @((New-FlJob 7001)) }; flakyLogs = @{ '7001' = 'error: could not compile' }; flakyIssues = @{} }
Check ($mg7.Rows.Count -eq 1 -and $mg7.Rows[0].text -eq 'MERGE-GROUP FAIL PR #3170 test: (test not found in log)  no test name in the log  https://github.com/mailcrane/mailcrane/actions/runs/700' -and $mg7.Writes.Count -eq 0) "MERGE-GROUP FAIL: no test name gives a row and no issue (got '$(@($mg7.Rows).text)')"
# A log that is gone (404): a note, no row, not cached.
$mg7b = Invoke-Mg @{ flakyRuns = @((& $mgRun 701 'failure')); flakyJobs = @{ '701/1' = @((New-FlJob 7011)) }; flakyLogs = @{}; flakyIssues = @{} }
Check ($mg7b.Rows.Count -eq 0 -and ($mg7b.Notes -join ' ') -match 'log of run 701 job test could not be read' -and -not $mg7b.State.logs.ContainsKey('701/1/7011')) "MERGE-GROUP FAIL: a gone log is a note, no row (got '$($mg7b.Notes -join ' | ')')"

# (7) the sweep never touches the PR: every write is an issue open or a comment on a Flaky: issue.
$allWrites = @($mg1.Writes) + @($mg2.Writes) + @($mg3.Writes) + @($mg4.Writes) + @($mg5.Writes)
Check (@($allWrites | Where-Object { $_.Kind -notin 'open', 'comment' -or ($_.Kind -eq 'comment' -and $_.Number -eq 3170) -or ($_.Labels -and (@($_.Labels) | Where-Object { $_ -in 'agent-ready', 'needs-human' })) }).Count -eq 0) 'MERGE-GROUP FAIL: no write re-queues, labels or comments on the PR'

# (8) gh failing on a read or a write: the row prints with "issue search failed", no throw, the other rows stay.
$mg8 = Invoke-Mg $mgBase $null $mgNow @{ Issues = { param($n) $null } }
Check ($mg8.Rows.Count -eq 1 -and $mg8.Rows[0].text -eq "MERGE-GROUP FAIL PR #3170 windows (4/4): $mgTest  issue search failed  $mgLink" -and $mg8.Writes.Count -eq 0) "MERGE-GROUP FAIL: a failed search prints the row (got '$(@($mg8.Rows).text)')"
$mg8b = Invoke-Mg (Merge-Fl $mgBase @{ flakyWriteFail = $true })
Check ($mg8b.Rows.Count -eq 1 -and $mg8b.Rows[0].text -match 'issue search failed \(the issue could not be opened\)' -and $mg8b.State.mgWritten.Count -eq 0) "MERGE-GROUP FAIL: a failed write prints the row and is tried again next sweep (got '$(@($mg8b.Rows).text)')"
Check ($mg8b.Rows[0].flagged) 'MERGE-GROUP FAIL: an issue that could not be opened flags the row (exit 1)'
$mg8d = Invoke-Mg (Merge-Fl $mgBase @{ flakyIssues = $mgOpen; flakyComments = @{ '3200' = @('x') }; flakyWriteFail = $true })
Check ($mg8d.Rows.Count -eq 1 -and $mg8d.Rows[0].text -match 'the comment could not be written' -and $mg8d.Rows[0].flagged) "MERGE-GROUP FAIL: a comment that could not be written flags the row (got '$(@($mg8d.Rows).text)')"
# Two tests that share a last segment are two writes in the ledger, not one.
$mgSameSeg = "        FAIL [   1.0s] crate-a mod_x::it_parses`n        FAIL [   1.0s] crate-b mod_y::it_parses"
$mg8e = Invoke-Mg (Merge-Fl $mgBase @{ flakyLogs = @{ '161529324608' = $mgSameSeg } })
Check ($mg8e.Rows.Count -eq 2 -and $mg8e.Writes.Count -eq 2 -and $mg8e.State.mgWritten.Count -eq 2) "MERGE-GROUP FAIL: two tests with one last segment are written twice (got $($mg8e.Writes.Count) writes, $($mg8e.State.mgWritten.Count) ledger)"
# An old run list (this sweep could not read one) writes nothing.
$mg8fState = Read-FlakyState ''
$mg8fState.listing = @{ at = $mgNow.AddDays(-8).ToString('o'); runs = @((& $mgRun)) }
$mg8fIo = New-FlakyFixtureIo (ConvertTo-FlFixture $mgBase)
$mg8fRes = Get-MergeGroupFailRows $mg8fIo $mg8fState $mgNow 'mailcrane/mailcrane'
$mg8fW = & $mg8fIo.Writes
Check (@($mg8fRes.Rows).Count -eq 0 -and @($mg8fW).Count -eq 0 -and (@($mg8fRes.Notes) -join ' ') -match 'run list could not be read') "MERGE-GROUP FAIL: an old run list gives no row and no write (got '$(@($mg8fRes.Notes) -join ' ')')"
# A cache saved nested before #3191 (one job holding every id, a list in the name list) is dropped on read.
$mgNestFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-mg-nest-$PID.json"
try {
    $nest = @{ jobs = @{ '1/1' = @{ at = $mgNow.ToString('o'); jobs = @(@{ Id = @('5001', '5002'); Name = @('a', 'b'); Step = @('s', 's') }) }; '2/1' = @{ at = $mgNow.ToString('o'); jobs = @(@{ Id = '7'; Name = 'test'; Step = 's' }) } }
        logs = @{ '1/1/5' = @{ at = $mgNow.ToString('o'); names = @(, @('x y', 'x z')) }; '2/1/7' = @{ at = $mgNow.ToString('o'); names = @('x y') } } }
    Set-Content -LiteralPath $mgNestFile -Encoding utf8 -Value ($nest | ConvertTo-Json -Depth 12)
    $nestState = Read-FlakyState $mgNestFile
    Check (-not $nestState.jobs.ContainsKey('1/1') -and $nestState.jobs.ContainsKey('2/1') -and -not $nestState.logs.ContainsKey('1/1/5') -and $nestState.logs.ContainsKey('2/1/7')) "MERGE-GROUP FAIL: nested cache entries from before the fix are dropped, others kept (jobs: $($nestState.jobs.Keys -join ','); logs: $($nestState.logs.Keys -join ','))"
} finally { Remove-Item -LiteralPath $mgNestFile -ErrorAction SilentlyContinue }
$mg8c = Invoke-Mg (Merge-Fl $mgBase @{ flakyIssues = $mgOpen }) $null $mgNow @{ Comments = { param($n) throw 'gh broke' } }
Check ($mg8c.Rows.Count -eq 1 -and $mg8c.Rows[0].text -match 'issue search failed' -and $mg8c.Writes.Count -eq 0) 'MERGE-GROUP FAIL: a throwing comment read is a row, not an error'
$mg8d = Invoke-Mg (Merge-Fl $mgBase @{ flakyRuns = @((& $mgRun), (& $mgRun 800 'failure')) }) $null $mgNow @{ Jobs = { param($id, $att) if ("$id" -eq '800') { throw 'boom' } else { , @($mgJobs) } } }
Check ($mg8d.Rows.Count -eq 1 -and ($mg8d.Notes -join ' ') -match 'jobs of run 800') "MERGE-GROUP FAIL: a run whose jobs can't be read is a note; the other row stays (got $($mg8d.Rows.Count) rows)"

# (9) a hostile test name: sanitised, capped at 200, and in code spans only.
$mgEvil = "        FAIL [   1.0s] crate $esc[31mx::``@octocat``_#123_$('y' * 10000)"
$mg9 = Invoke-Mg @{ flakyRuns = @((& $mgRun 900 'failure')); flakyJobs = @{ '900/1' = @((New-FlJob 9001)) }; flakyLogs = @{ '9001' = $mgEvil }; flakyIssues = @{} }
$evilTitle = "$($mg9.Writes[0].Title)"
Check ($mg9.Rows.Count -eq 1 -and $mg9.Rows[0].test.Length -le 200 -and $mg9.Rows[0].test -notmatch "\x1b" -and $evilTitle -match '^Flaky: `[^`]+`$' -and $evilTitle.Contains("'@octocat'") -and $mg9.Writes[0].Body -match '- Test: `[^`]+`') "MERGE-GROUP FAIL: a hostile name is sanitised, capped and kept in a code span (got '$evilTitle')"

# (10) a branch not in the queue form: PR unknown, still a row; more than 5 failed tests: said in the row.
$mg10 = Invoke-Mg @{ flakyRuns = @((& $mgRun 1000 'failure' 'gh-readonly-queue/main/not-a-pr')); flakyJobs = @{ '1000/1' = @((New-FlJob 10001)) }; flakyLogs = @{ '10001' = $mgOneLog }; flakyIssues = @{} }
Check ($mg10.Rows.Count -eq 1 -and $mg10.Rows[0].text -match '^MERGE-GROUP FAIL PR unknown test: a-bin sync::tests::shared_one  ' -and $mg10.Writes[0].Body.Contains('- PR unknown')) "MERGE-GROUP FAIL: an odd branch is PR unknown (got '$(@($mg10.Rows).text)')"
$mgSix = (1..6 | ForEach-Object { "        FAIL [   1.0s] a-bin t::many_$_" }) -join "`n"
$mg11 = Invoke-Mg @{ flakyRuns = @((& $mgRun 1100 'failure')); flakyJobs = @{ '1100/1' = @((New-FlJob 11001)) }; flakyLogs = @{ '11001' = $mgSix }; flakyIssues = @{} }
Check ($mg11.Rows.Count -eq 5 -and $mg11.Writes.Count -eq 5 -and $mg11.Rows[0].text -match '\(more than 5 tests failed; the first 5 are named\)$') "MERGE-GROUP FAIL: six failed tests give five rows that say there were more, and at most 5 writes (got $($mg11.Rows.Count) rows, $($mg11.Writes.Count) writes)"
$mgSeven = @{ flakyRuns = @((& $mgRun 1100 'failure'), (& $mgRun 1101 'failure')); flakyJobs = @{ '1100/1' = @((New-FlJob 11001)); '1101/1' = @((New-FlJob 11011)) }; flakyLogs = @{ '11001' = $mgSix; '11011' = '        FAIL [   1.0s] a-bin t::seventh' }; flakyIssues = @{} }
$mg12 = Invoke-Mg $mgSeven
Check ($mg12.Writes.Count -eq 5 -and @($mg12.Rows | Where-Object { $_.text -match 'UNFILED \(issue not filed \(limit\)\)' }).Count -eq 1) "MERGE-GROUP FAIL: the sixth write in one sweep waits (got $($mg12.Writes.Count) writes)"

# (11) the -Json fixture: the row prints and the issue write is recorded, not sent.
$mgFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-mg-$PID.json"
$mgStateFile = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-mg-state-$PID.json"
try {
    $mgData = $data | ConvertTo-Json -Depth 30 | ConvertFrom-Json
    foreach ($k in $mgBase.Keys) { $mgData | Add-Member -NotePropertyName $k -NotePropertyValue $mgBase[$k] -Force }
    $mgData | ConvertTo-Json -Depth 30 | Set-Content -LiteralPath $mgFile -Encoding utf8
    $mgOut = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $mgFile -FlakyStateFile $mgStateFile -Now '2026-12-28T08:00:00Z') -join "`n"
    Check ($mgOut.Contains("MERGE-GROUP FAIL PR #3170 windows (4/4): $mgTest  filed #900001 (opened)  $mgLink") -and $mgOut.Contains("pr-sweep: merge-group fail: recorded, not sent: open issue 'Flaky: ``$mgTest``'")) "MERGE-GROUP FAIL: -Json prints the row and the recorded write: $mgOut"
    $mgJson = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $mgFile -Now '2026-12-28T08:00:00Z' -Out json) -join "`n" | ConvertFrom-Json
    Check (@($mgJson.mergeGroupFail).Count -eq 1 -and $mgJson.mergeGroupFail[0].pr -eq '3170' -and @($mgJson.mergeGroupWrites).Count -eq 1) '-Out json carries mergeGroupFail and mergeGroupWrites'
} finally {
    Remove-Item -LiteralPath $mgFile, $mgStateFile -ErrorAction SilentlyContinue
}

# OVERDUE-WAKE (#3257): an always-on seat whose wake-gate state says its next wake-up was due before now.
$owDir = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-wake-$PID"
New-Item -ItemType Directory -Force $owDir | Out-Null
$owSaved = @{ Dir = $env:MAILCRANE_WAKE_DIR; Seat = $env:DEV_SYNC_SEAT }
try {
    $owNow = [datetime]::Parse('2026-12-30T12:00:00Z').ToUniversalTime()
    function Set-Wake([string] $Seat, [string] $Text) { Set-Content -LiteralPath (Join-Path $owDir "wake-gate-$Seat.json") -Encoding utf8 -Value $Text }
    function New-WakeBoard([string] $Seat, [string] $Status, [string] $State = 'OPEN', $At = $null) {
        $item = @{ content = @{ number = 77; state = $State; __typename = 'Issue' }
            fieldValues = @{ nodes = @(@{ name = $Seat; field = @{ name = 'Seat' } }, @{ name = $Status; updatedAt = $At; field = @{ name = 'Status' } }) } }
        return (@{ data = @{ organization = @{ projectV2 = @{ items = @{ nodes = @($item) } } }; repository = @{ pullRequests = @{ nodes = @() } } } } | ConvertTo-Json -Depth 12 | ConvertFrom-Json)
    }
    function Get-Ow([string] $Self = 'lead', $Data = (New-WakeBoard 'dev1' 'In review'), [bool] $Board = $true) {
        return (@(Get-OverdueWakeRows $owDir $owNow $Self $Data $Board | ForEach-Object { "$($_.Detail -replace '^mailbot\.(\S+) .*$', '$1'):$($_.Flag)" }) -join ',')
    }
    Check ((Get-Ow) -eq '') "OVERDUE-WAKE: no state files, no rows (got '$(Get-Ow)')"
    foreach ($s in 'lead', 'dev1', 'review', 'qa', 'dev2', 'coach') { Set-Wake $s '{"board":"x","nextWakeDue":"2026-12-30T11:48:30.0000000Z"}' }
    Check ((Get-Ow) -eq 'dev1:OVERDUE-WAKE,review:OVERDUE-WAKE,qa:OVERDUE-WAKE') "OVERDUE-WAKE: one row per always-on seat but the sweeping one (got '$(Get-Ow)')"
    Check ((Get-Ow 'mailbot.review') -eq 'lead:OVERDUE-WAKE,dev1:OVERDUE-WAKE,qa:OVERDUE-WAKE') "OVERDUE-WAKE: the sweeping seat with the mailbot. prefix (got '$(Get-Ow 'mailbot.review')')"
    Check ((Get-Ow '') -eq 'lead:OVERDUE-WAKE,dev1:OVERDUE-WAKE,review:OVERDUE-WAKE,qa:OVERDUE-WAKE') "OVERDUE-WAKE: a sweep by no seat names all four (got '$(Get-Ow '')')"
    $owWant = @(Get-OverdueWakeRows $owDir $owNow 'lead' (New-WakeBoard 'dev1' 'In review') $true @('lead,dev1, review') | ForEach-Object { $_.Detail }) -join ','
    Check ($owWant -match 'dev1.*review' -and $owWant -notmatch 'qa') "OVERDUE-WAKE: a seat left out of -ExpectedSeats has no row (got '$owWant')"
    $owRow = @(Get-OverdueWakeRows $owDir $owNow 'lead' (New-WakeBoard 'dev1' 'In review') $true | Where-Object { $_.Detail -match 'review' })
    Check ($owRow.Count -eq 1 -and $owRow[0].Issue -eq 0 -and $owRow[0].Detail -eq 'mailbot.review should have woken 11 min ago (wake-gate state)') "OVERDUE-WAKE: the row's text (got '$($owRow.Detail)')"
    $noDev1 = 'review:OVERDUE-WAKE,qa:OVERDUE-WAKE'
    Check ((Get-Ow 'lead' (New-WakeBoard 'dev1' 'In progress')) -eq $noDev1) 'OVERDUE-WAKE: dev1 with an item In progress has no row'
    Check ((Get-Ow 'lead' (New-WakeBoard 'dev1' 'In progress' 'CLOSED')) -match 'dev1') 'OVERDUE-WAKE: a closed item In progress does not excuse dev1'
    Check ((Get-Ow 'lead' (New-WakeBoard 'review' 'In progress')) -match 'dev1.*review') "OVERDUE-WAKE: another seat's item excuses neither dev1 nor that seat"
    Check ((Get-Ow 'lead' $null $false) -eq $noDev1) 'OVERDUE-WAKE: with the board not read, dev1 is not judged'
    # dev1's time also counts from the last Status change of its items: 65 min, and the later of the two.
    Set-Wake 'dev1' '{"board":"x","nextWakeDue":"2026-12-30T09:00:00.0000000Z"}'
    Check ((Get-Ow 'lead' (New-WakeBoard 'dev1' 'In review' 'OPEN' '2026-12-30T11:58:00Z')) -eq $noDev1) 'OVERDUE-WAKE: dev1 just after its item left In progress has no row'
    Check ((Get-Ow 'lead' (New-WakeBoard 'dev1' 'Done' 'CLOSED' '2026-12-30T11:58:00Z')) -eq $noDev1) 'OVERDUE-WAKE: nor just after its item went to Done and closed'
    Check ((Get-Ow 'lead' (New-WakeBoard 'dev1' 'In review' 'OPEN' '2026-12-30T10:55:00Z')) -eq $noDev1) 'OVERDUE-WAKE: nor at exactly 65 min'
    $owRow = @(Get-OverdueWakeRows $owDir $owNow 'lead' (New-WakeBoard 'dev1' 'In review' 'OPEN' '2026-12-30T10:54:00Z') $true | Where-Object { $_.Detail -match 'dev1' })
    Check ($owRow.Count -eq 1 -and $owRow[0].Detail -match 'woken 1 min ago') "OVERDUE-WAKE: dev1 has a row once 65 min have passed, counted from the change (got '$($owRow.Detail)')"
    foreach ($at in $null, 'soon') { Check ((Get-Ow 'lead' (New-WakeBoard 'dev1' 'In review' 'OPEN' $at)) -match 'dev1') "OVERDUE-WAKE: a change time of '$at' doesn't excuse dev1" }
    Check ((Get-Ow 'lead' (New-WakeBoard 'dev2' 'In review' 'OPEN' '2026-12-30T11:58:00Z')) -match 'dev1') "OVERDUE-WAKE: another seat's change doesn't excuse dev1"
    Check ((Get-Ow 'lead' (New-WakeBoard 'review' 'In review' 'OPEN' '2026-12-30T11:58:00Z')) -match 'review') 'OVERDUE-WAKE: only dev1 is judged by the board'
    Set-Wake 'dev1' '{"board":"x","nextWakeDue":"2026-12-30T11:50:00.0000000Z"}'
    $owRow = @(Get-OverdueWakeRows $owDir $owNow 'lead' (New-WakeBoard 'dev1' 'In review' 'OPEN' '2026-12-30T08:00:00Z') $true | Where-Object { $_.Detail -match 'dev1' })
    Check ($owRow.Count -eq 1 -and $owRow[0].Detail -match 'woken 10 min ago') "OVERDUE-WAKE: an older change doesn't bring dev1's time forward (got '$($owRow.Detail)')"
    Check ((Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'pr-sweep.ps1')) -match 'ProjectV2ItemFieldSingleSelectValue \{ name updatedAt field') "OVERDUE-WAKE: the board query asks for the value's updatedAt"
    Set-Wake 'dev1' '{"board":"x","nextWakeDue":"2026-12-30T12:00:01.0000000Z"}'   # not yet due
    Set-Wake 'review' '{"board":"x"}'                                               # an older script's state
    Set-Wake 'qa' '{"board":"x","nextWakeDue":"soon"}'
    Check ((Get-Ow) -eq '') "OVERDUE-WAKE: a future, missing or unparseable time gives no row (got '$(Get-Ow)')"
    foreach ($bad in '{"nextWakeDue":', '[]', '5', '') { Set-Wake 'qa' $bad; Check ((Get-Ow) -eq '') "OVERDUE-WAKE: a corrupt state ('$bad') gives no row (got '$(Get-Ow)')" }

    # The whole sweep: the row prints, counts and fails it; without MAILCRANE_WAKE_DIR a -Json sweep reads no state.
    Set-Wake 'qa' '{"board":"x","nextWakeDue":"2026-12-30T11:00:00.0000000Z"}'
    # A board read in part doesn't judge dev1, whose In progress item may be on the missing page; a full one does.
    Set-Wake 'dev1' '{"board":"x","nextWakeDue":"2026-12-30T09:00:00.0000000Z"}'
    $owPart = Join-Path $owDir 'partial.json'
    $owSaved.Out = @(foreach ($part in $true, $false) {
            $d = New-WakeBoard 'dev1' 'In review'; $d | Add-Member -NotePropertyName boardPartial -NotePropertyValue $part
            Set-Content -LiteralPath $owPart -Encoding utf8 -Value ($d | ConvertTo-Json -Depth 12)
            $env:DEV_SYNC_SEAT = 'lead'; $env:MAILCRANE_WAKE_DIR = $owDir
            (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $owPart -NoBus -NoHeavy -NoMemory -Now '2026-12-30T12:00:00Z' 2>&1 | ForEach-Object { "$_" }) -join "`n"
        })
    Check ($owSaved.Out[0] -match 'OVERDUE-WAKE\s+mailbot\.qa' -and $owSaved.Out[0] -notmatch 'OVERDUE-WAKE\s+mailbot\.dev1') "OVERDUE-WAKE: a board read in part doesn't judge dev1: $($owSaved.Out[0])"
    Check ($owSaved.Out[1] -match 'OVERDUE-WAKE\s+mailbot\.dev1') "OVERDUE-WAKE: a full board does: $($owSaved.Out[1])"
    Remove-Item -LiteralPath (Join-Path $owDir 'wake-gate-dev1.json')
    $owFix = Join-Path $owDir 'fixture.json'
    Set-Content -LiteralPath $owFix -Encoding utf8 -Value '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}'
    $env:DEV_SYNC_SEAT = 'lead'; $env:MAILCRANE_WAKE_DIR = $owDir
    $owRun = { (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $owFix -NoBoard -NoBus -NoHeavy -NoMemory -Now '2026-12-30T12:00:00Z' 2>&1 | ForEach-Object { "$_" }) -join "`n" }
    $owOut = & $owRun
    Check ($LASTEXITCODE -eq 1 -and $owOut -match '(?m)^\s*0\s+OVERDUE-WAKE\s+mailbot\.qa should have woken 60 min ago \(wake-gate state\)' -and $owOut -match '; 1 issue\(s\) flagged;') "OVERDUE-WAKE: the sweep prints and counts the row and exits 1: $owOut"
    Remove-Item Env:\MAILCRANE_WAKE_DIR
    $owOut = & $owRun
    Check ($LASTEXITCODE -eq 0 -and $owOut -notmatch 'OVERDUE-WAKE') "OVERDUE-WAKE: a -Json sweep with no folder named reads no state: $owOut"
} finally {
    if ($owSaved.Dir) { $env:MAILCRANE_WAKE_DIR = $owSaved.Dir } else { Remove-Item Env:\MAILCRANE_WAKE_DIR -ErrorAction SilentlyContinue }
    if ($owSaved.Seat) { $env:DEV_SYNC_SEAT = $owSaved.Seat } else { Remove-Item Env:\DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force -LiteralPath $owDir -ErrorAction SilentlyContinue
}

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
