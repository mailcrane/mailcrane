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
        [string] $Updated = '2026-11-28T19:25:00Z', [string] $Pushed = '2026-11-28T19:00:00Z')
    if ($null -eq $Checks) {
        $Checks = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/2' })
    }
    @{
        number = $Number; title = "PR $Number"; isDraft = $Draft; headRefOid = $head
        mergeable = $Mergeable; mergeStateStatus = $Merge; updatedAt = $Updated
        labels = @{ nodes = @($Labels | ForEach-Object { @{ name = $_ } }) }
        files = @{ nodes = @($Files | ForEach-Object { @{ path = $_ } }) }
        mergeQueueEntry = $Queue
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
    ) -Pushed '2026-11-28T17:00:00Z' -Comments @($cleared)),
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
    (New-Pr 671 -Comments @($cleared)),
    # 6. Cleared, but it touches android/ and has no qa-verified: waiting on QA, not ready.
    (New-Pr 648 -Files @('android/app/src/main/x.kt') -Comments @($cleared)),
    # 7. The same with qa-verified: ready.
    (New-Pr 630 -Files @('android/app/src/main/x.kt') -Labels @('fleet', 'qa-verified') -Comments @($cleared)),
    # 8. Cleared at an older head only: waiting on review.
    (New-Pr 684 -Comments @(@{ body = '**mailbot.review:** #684 1234567: no findings. Cleared.'; createdAt = '2026-11-28T19:00:00Z' })),
    # 9. An approving GitHub review on the head also clears it.
    (New-Pr 690 -Reviews @(@{ state = 'APPROVED'; commit = @{ oid = $head }; submittedAt = '2026-11-28T19:00:00Z' })),
    # 10. In the queue: nothing to do.
    (New-Pr 644 -Queue @{ state = 'QUEUED'; position = 1 } -Comments @($cleared)),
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
$rows = Get-SweepRows $data $now
function Row([int] $N) { $rows | Where-Object { $_.PR -eq $N } }

Check ((Row 619).Flags -match 'QUEUE-EJECTED \(merge_conflict at 17:29 UTC\)') "#619's ejection is flagged with its reason and time (got '$((Row 619).Flags)')"
Check ((Row 619).Flags -notmatch 'READY-TO-QUEUE') 'an ejected PR is not also ready to queue'
Check ((Row 679).Flags -match 'CI-FAIL' -and (Row 679).CI -eq 'red' -and (Row 679).Waiting -eq 'owner') "#679's red ci-ok is CI-FAIL, waiting on its owner (got '$((Row 679).Flags)')"
Check ((Row 572).Flags -match 'CONFLICT' -and (Row 572).Waiting -eq 'owner') 'a conflict is flagged, waiting on its owner'
Check ((Row 543).Flags -match 'NO-CI') 'a head with no CI for 20 minutes is NO-CI'
Check ((Row 671).Flags -match 'READY-TO-QUEUE' -and (Row 671).Waiting -eq 'lead') "a comment clearance at the head, green, makes #671 READY-TO-QUEUE (got '$((Row 671).Flags)')"
Check ((Row 648).Waiting -eq 'QA' -and (Row 648).Flags -notmatch 'READY') 'cleared android/ work without qa-verified waits on QA'
Check ((Row 630).Flags -match 'READY-TO-QUEUE') 'cleared android/ work with qa-verified is ready to queue'
Check ((Row 684).Waiting -eq 'review') 'a clearance of an older head does not count'
Check ((Row 690).Flags -match 'READY-TO-QUEUE') 'an approving review on the head clears it'
Check ((Row 644).Waiting -eq 'queue' -and -not (Row 644).Flags) 'a queued PR has no flags'
Check ((Row 674).Waiting -eq 'owner (wip)' -and -not (Row 674).Flags) 'a quiet wip draft is not flagged idle'
Check ((Row 662).Flags -match 'IDLE' -and (Row 662).Waiting -eq 'review') 'two hours waiting on review is IDLE'
Check ((Row 641).Flags -notmatch 'QUEUE-EJECTED') 'a push after the removal clears the ejection'

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
