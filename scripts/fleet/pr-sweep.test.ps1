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
        [string] $ClearedAt = '', [bool] $QaPassed = $false)
    if ($null -eq $Checks) {
        $Checks = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/2' })
    }
    @{
        number = $Number; title = "PR $Number"; isDraft = $Draft; headRefOid = $head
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
        timelineItems = @{ nodes = @(@{ __typename = 'PullRequestCommit'; commit = @{ committedDate = $Pushed; pushedDate = $Pushed } }) + $Timeline }
        commits = @{ nodes = @(@{ commit = @{ committedDate = $Pushed; statusCheckRollup = @{ contexts = @{ nodes = $Checks } } } }) }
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
$data = @{ data = @{ repository = @{ pullRequests = @{ nodes = $prs } } } } | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$rows = Get-SweepRows $data $now { param($pr) [bool]$pr.clearedAtHead } { param($pr) [bool]$pr.qaPassedAtHead -or @($pr.labels.nodes | Where-Object { $_.name -in 'qa-verified', 'qa-light' }).Count -gt 0 }
function Row([int] $N) { $rows | Where-Object { $_.PR -eq $N } }

Check ((Row 619).Flags -match 'QUEUE-EJECTED \(merge_conflict at 17:29 UTC\)') "#619's ejection is flagged with its reason and time (got '$((Row 619).Flags)')"
Check ((Row 619).Flags -notmatch 'READY-TO-QUEUE') 'an ejected PR is not also ready to queue'
Check ((Row 679).Flags -match 'CI-FAIL' -and (Row 679).CI -eq 'red' -and (Row 679).Waiting -eq 'owner') "#679's red ci-ok is CI-FAIL, waiting on its owner (got '$((Row 679).Flags)')"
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

# #974: the hourly report's data block.
# UTC throughout: a [datetime] literal with Z is local time, and DateTime comparisons ignore the zone.
$repAt = ([datetime]'2026-11-29T15:40:00Z').ToUniversalTime()
$repComments = @(
    @{ user = @{ login = 'fleet-account' }; created_at = '2026-11-29T13:37:00Z'; body = '**mailbot.lead: report, 29 Nov 13:40 UTC (hourly)**' },
    @{ user = @{ login = 'fleet-account' }; created_at = '2026-11-29T14:37:03Z'; body = '**mailbot.lead: report, 29 Nov 14:40 UTC (hourly)**' },
    @{ user = @{ login = 'someone-else' }; created_at = '2026-11-29T15:00:00Z'; body = '**mailbot.lead: report, forged' },
    @{ user = @{ login = 'fleet-account' }; created_at = '2026-11-29T15:10:00Z'; body = 'a note, not a report' }) | ConvertTo-Json -Depth 5 | ConvertFrom-Json
$repSince = Get-ReportSince $repComments 'fleet-account' $repAt
Check ($repSince -eq ([datetime]'2026-11-29T14:37:03Z').ToUniversalTime()) "the window starts at the fleet's newest report, not another author's or a non-report (got $repSince)"
$marked = @([pscustomobject]@{ user = @{ login = 'fleet-account' }; created_at = '2026-11-29T14:37:03Z'; body = "**mailbot.lead: report, x`n<!-- pr-sweep report data to 2026-11-29T14:30:00Z -->" })
Check ((Get-ReportSince $marked 'fleet-account' $repAt) -eq ([datetime]'2026-11-29T14:30:00Z').ToUniversalTime()) "a report with an end marker starts the next window where its data ended, not when it was posted"
Check ((Get-ReportSince @() 'fleet-account' $repAt) -eq $repAt.AddHours(-1)) 'with no report yet, the window is the last hour'
$tally = Get-ChecklistTally "- [ ] **#70 Release builds signed.** x`n- [x] **Gmail** y`n- [ ] #905 Drawer first tap`n- [x] #895 Update password`n- [X] #696 Swipes`n  - [ ] not a list item of either kind`nplain text"
Check ($tally.FleetDone -eq 2 -and $tally.FleetAll -eq 3 -and $tally.MaintainerDone -eq 1 -and $tally.MaintainerAll -eq 2) "the checklist tally splits fleet and maintainer items (got $($tally.FleetDone)/$($tally.FleetAll), $($tally.MaintainerDone)/$($tally.MaintainerAll))"
$repMerged = @(
    @{ number = 965; title = 'fix: keep a server flag | across a reset'; mergedAt = '2026-11-29T15:19:00Z' },
    @{ number = 969; title = 'fix(fleet): newest ci-ok @someone'; mergedAt = '2026-11-29T14:50:00Z' },
    @{ number = 940; title = 'before the window'; mergedAt = '2026-11-29T14:00:00Z' }) | ConvertTo-Json -Depth 5 | ConvertFrom-Json
$repRuns = @(
    @{ workflowName = 'CI'; status = 'completed'; conclusion = 'success'; createdAt = '2026-11-29T14:40:00Z' },
    @{ workflowName = 'CI'; status = 'completed'; conclusion = 'failure'; createdAt = '2026-11-29T14:45:00Z' },
    @{ workflowName = 'CI'; status = 'completed'; conclusion = 'cancelled'; createdAt = '2026-11-29T14:46:00Z' },
    @{ workflowName = 'Security'; status = 'completed'; conclusion = 'failure'; createdAt = '2026-11-29T15:00:00Z' },
    @{ workflowName = 'CI'; status = 'in_progress'; conclusion = ''; createdAt = '2026-11-29T15:35:00Z' },
    @{ workflowName = 'CI'; status = 'completed'; conclusion = 'failure'; createdAt = '2026-11-29T14:00:00Z' }) | ConvertTo-Json -Depth 5 | ConvertFrom-Json
$repRows = @(
    [pscustomobject]@{ PR = 977; Title = 'docs(fleet): rules'; CI = 'green'; Notes = 'cleared'; Waiting = 'queue'; Idle = 5; Flags = ''; Draft = $false },
    [pscustomobject]@{ PR = 944; Title = 'colour flags B'; CI = 'green'; Notes = 'cleared, needs QA'; Waiting = 'QA'; Idle = 40; Flags = 'QA-STALL'; Draft = $false },
    [pscustomobject]@{ PR = 962; Title = 'moved message'; CI = 'green'; Notes = 'needs QA'; Waiting = 'review'; Idle = 12; Flags = ''; Draft = $false },
    [pscustomobject]@{ PR = 967; Title = 'html squished'; CI = 'green'; Notes = ''; Waiting = 'review'; Idle = 30; Flags = ''; Draft = $false })
$repLines = Format-SweepReport $repSince $repAt $repMerged $repRuns $tally $repRows @{ 977 = 'docs'; 944 = 'dev2' } @([pscustomobject]@{ Seat = 'spec'; LastSeen = 'last seen 15:01 UTC 2026-11-29' })
$repText = $repLines -join "`n"
Check ($repLines[0].StartsWith('**mailbot.lead: report')) "the block starts with the exact prefix (got '$($repLines[0])')"
Check ($repLines[0] -eq '**mailbot.lead: report, 29 Nov 15:40 UTC (hourly)**') "the first line names the report's time (got '$($repLines[0])')"
Check ($repText -match 'Merged since 14:37 \(2\)' -and $repText -notmatch '#940') 'merges are counted in the window only'
Check ($repText.IndexOf('| #969 |') -lt $repText.IndexOf('| #965 |')) 'merges are listed oldest first'
Check ($repText -match 'keep a server flag \\\| across' -and $repText -match "@$([char]0x200B)someone") "a title's pipe is escaped and its @mention can't notify"
Check ($repText -match '- 5 Actions runs: 1 succeeded, 2 failed, 1 cancelled, 1 still going') "runs are counted in the window by outcome"
Check ($repText -match 'CI \(1 failed, 1 cancelled\); Security \(1 failed, 0 cancelled\)') 'failures and cancels are grouped by workflow'
Check ($repText -match 'fleet items \*\*2 of 3 done\*\*; maintainer items 1 of 2') 'the checklist tally is in the headline'
Check ($repText -match '\| #944 colour flags B \| CI green, cleared, needs QA, QA-STALL \| QA \| dev2 \|') 'an open PR shows its stage, wait and owner'
Check ($repText -match '\| #962 moved message \| [^|]+ \| review \| \? \|') "an open PR with no known owner shows '?'"
Check ($repText -match 'Waiting on review: 2; oldest #967, 30 min') 'the oldest review wait is named'
Check ($repText -match 'Waiting on QA: 1; oldest #944, 40 min') 'the oldest QA wait is named'
Check ($repText -match 'Seats offline: spec \(last seen 15:01') 'seats offline are listed'
$odd = Format-SweepReport $repSince $repAt @([pscustomobject]@{ number = 1; title = 'no time' }, [pscustomobject]@{ number = 2; title = 'bad'; mergedAt = 'soon' }) @() $tally @() @{} @()
Check (($odd -join "`n") -match 'Merged since 14:37 \(0\)') 'a merge without a readable time is skipped, not a crash'
Check (@($repLines | Where-Object { $_ -eq '- _(the lead)_' }).Count -eq 3) 'the headline, decisions and problems are left for the lead'
Check ($repLines[-1] -eq '<!-- pr-sweep report data to 2026-11-29T15:40:00Z -->') "the block ends with its data's end time (got '$($repLines[-1])')"
Check ((Get-ReportSince @([pscustomobject]@{ user = @{ login = 'fleet-account' }; created_at = '2026-11-29T15:47:00Z'; body = $repText }) 'fleet-account' $repAt.AddHours(1)) -eq $repAt) 'a pasted block is read back: the next window starts at its end'
Check ($repText -notmatch 'Owners need the project board') 'with the board read, no owner note'
$noBoardText = (Format-SweepReport $repSince $repAt @() @() $tally $repRows @{} @() $false) -join "`n"
Check ($noBoardText -match 'Owners need the project board') 'with -NoBoard, the block says owners are unknown'
$list = ConvertFrom-JsonList '[{"n":1},{"n":2}]'
Check ($list.Count -eq 2 -and $list[1].n -eq 2) "a JSON array from gh becomes separate items (got $($list.Count))"
Check ((ConvertFrom-JsonList '').Count -eq 0) 'no output from gh is an empty list'
# The whole script, from a fixture: -Report prints the block and exits 0.
$repFixture = Join-Path ([IO.Path]::GetTempPath()) "pr-sweep-report-$PID.json"
@{ data = @{ repository = @{ pullRequests = @{ nodes = @() }; readyIssues = @{ nodes = @() }; leadIssues = @{ nodes = @() }; leadPrs = @{ nodes = @() } } }
    # Unrolled: Windows PowerShell serialises an array from ConvertFrom-Json as {value, Count}.
    report = @{ comments = @($repComments | ForEach-Object { $_ }); merged = @($repMerged | ForEach-Object { $_ }); runs = @($repRuns | ForEach-Object { $_ }); checklist = '- [x] #1 a' } } | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $repFixture -Encoding UTF8
$env:MERGE_FLEET_ACCOUNT = 'fleet-account'
$repOut = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $repFixture -Report -NoBoard -Now '2026-11-29T15:40:00Z'
$repCode = $LASTEXITCODE
Remove-Item Env:MERGE_FLEET_ACCOUNT, $repFixture -ErrorAction SilentlyContinue
Check ($repCode -eq 0 -and "$(@($repOut)[0])".StartsWith('**mailbot.lead: report') -and ($repOut -join "`n") -match 'Merged since 14:37 \(2\)') "pr-sweep.ps1 -Report runs whole from a fixture (exit $repCode, first line '$(@($repOut)[0])')"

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
function Ready([int] $N, [string[]] $Labels, [string] $Body = '', [string] $Title = "issue $N", [bool] $Assigned = $false) {
    @{ number = $N; title = $Title; body = $Body; createdAt = '2026-11-01T00:00:00Z'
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
                    (Ready 100 @('agent-ready', 'area:ci') -Body 'Files: .github/workflows/ci.yml' -Assigned $true),  # dev2 lane, but claimed
                    (Ready 101 @('agent-ready', 'area:ci', 'blocked') -Body 'Files: .github/workflows/ci.yml'),        # dev2 lane, blocked
                    (Ready 102 @('agent-ready', 'area:ci') -Body 'Files: `android/app/build.gradle.kts`'),             # dev2's next
                    (Ready 103 @('agent-ready', 'area:docs') -Body 'Files: docs/fleet.md'),                            # docs lane, overlaps #620
                    (Ready 104 @('agent-ready', 'area:docs') -Body 'Files: website/index.html'),                       # docs' next
                    (Ready 105 @('agent-ready', 'area:android') -Body 'Files: android/app/src/main/x/Other.kt'),       # #900 isn't a fleet PR: no overlap
                    (Ready 106 @('agent-ready', 'security') -Title 'OpenPGP 2/5: read' -Body 'decrypt'),               # dev3 lane
                    (Ready 107 @('agent-ready', 'area:android', 'post-1.0')),                                           # never now
                    (Ready 108 @('agent-ready', 'area:android'))) }                                                     # on the board in progress
            leadIssues = @{ nodes = @((Lead 690 '2026-11-28T19:10:00Z'), (Lead 691 '2026-11-28T19:25:00Z')) }
            leadPrs = @{ nodes = @() }
        }
        organization = @{ projectV2 = @{ items = @{ nodes = @(
                        (Item 600 'dev1' 'In review'),     # dev1 is busy
                        (Item 108 'dev3' 'In progress'),   # dev3 too
                        (Item 601 'qa' 'QA'),              # qa is busy
                        (Item 602 'dev2' ''),              # dev2's item has no Status: idle, and a board gap
                        (Item 690 'dev2' 'Ready')) } } }
    }
} | ConvertTo-Json -Depth 20 | ConvertFrom-Json
$seatRows = Get-SeatRows $seatData
function SeatRow([string] $S) { $seatRows | Where-Object { $_.Seat -eq $S } }
Check (-not (SeatRow 'dev1') -and -not (SeatRow 'dev3') -and -not (SeatRow 'qa')) 'seats with an item in progress, in review or in QA are not idle'
Check ((SeatRow 'dev2').Next -match '^#102 ') "idle dev2 gets the oldest free, unblocked dev2-lane issue (got '$((SeatRow 'dev2').Next)')"
Check ((SeatRow 'docs').Next -match '^#104 ' -and (SeatRow 'docs').Why -match 'skipped #103 overlaps #620 \(docs/fleet.md\)') "docs skips the issue that overlaps an open fleet PR, naming it (got '$((SeatRow 'docs').Why)')"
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
$idle = Get-SeatRows $sigData $prRows $sigNow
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
    Check ($off -match 'SEATS OFFLINE \(no running process; rule 119\): spec \(last seen 11:20 UTC 2026-11-29\)' -and $off -match '1 seat\(s\) offline') "with spec's process absent, SEATS OFFLINE names it:`n$off"
    $on = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $allProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec') -join "`n"
    Check ($on -notmatch 'SEATS OFFLINE' -and $on -match '0 seat\(s\) offline') "with every seat present there's no row:`n$on"
    $offJson = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-sweep.ps1') -Json $offFixture -Now '2026-11-29T12:00:00Z' -ProcessFile $noSpecProcs -SeatStateFile $offState -ExpectedSeats 'dev1,docs,spec' -Out json) -join "`n" | ConvertFrom-Json
    Check ((@($offJson.seatsOffline) | ForEach-Object { $_.Seat }) -join ',' -eq 'spec') '-Out json carries seatsOffline'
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
function Life-Issue([int] $N, [string[]] $Labels = @(), [object[]] $Comments = @(), [string] $Created = '2026-11-29T08:00:00Z', [string] $LabelledAt = '', [string[]] $Assignees = @()) {
    $events = @()
    if ($LabelledAt) { $events += @{ createdAt = $LabelledAt; label = @{ name = 'agent-ready' } } }
    @{ number = $N; title = "Issue $N"; body = ''; createdAt = $Created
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
                        # Labelled 5 h ago (the issue is older): not yet.
                        (Life-Issue 705 -Labels @('agent-ready') -Created '2026-11-20T08:00:00Z' -LabelledAt '2026-11-29T15:00:00Z'),
                        # A bug, ready only 7 h: still listed before the older non-bugs.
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
Check ($lifeFlags -eq '801:SPECCED-UNLABELLED,802:SPECCED-UNLABELLED,706:READY-UNDISPATCHED,707:READY-UNDISPATCHED,701:READY-UNDISPATCHED,650:STALE-TASK,960:STALE-TASK') "the lifecycle rows, bugs first, then the oldest (got '$lifeFlags')"
Check (($life | Where-Object { $_.Issue -eq 801 }).Detail -match 'label-ready\.ps1 801') 'an unlabelled spec names the command that labels it'
Check (($life | Where-Object { $_.Issue -eq 707 }).Detail -match 'pipeline lane') 'pipeline work is marked'
Check (($life | Where-Object { $_.Issue -eq 960 }).Detail -match 'PR merged') 'a stale task says its PR merged'
# Without the board (-NoBoard), only the spec rows: the others would be wrong.
$lifeNoBoard = (@(Get-LifecycleRows (Life-Data $false) $lifeNow $fleet) | ForEach-Object { "$($_.Issue):$($_.Flag)" }) -join ','
Check ($lifeNoBoard -eq '801:SPECCED-UNLABELLED,802:SPECCED-UNLABELLED') "-NoBoard reports only the spec rows (got '$lifeNoBoard')"
# With the fleet's account unknown, no text counts (rule 96): no spec rows, and no PR hides a ready issue.
$unknown = (@(Get-LifecycleRows (Life-Data) $lifeNow '') | Where-Object { $_.Flag -eq 'SPECCED-UNLABELLED' }).Count
Check ($unknown -eq 0) 'with the fleet''s account unknown, no comment counts as a spec'

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
