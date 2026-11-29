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
        [string] $Updated = '2026-11-28T19:25:00Z', [string] $Pushed = '2026-11-28T19:00:00Z', [bool] $Cleared = $false)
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
$rows = Get-SweepRows $data $now { param($pr) [bool]$pr.clearedAtHead }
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

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
