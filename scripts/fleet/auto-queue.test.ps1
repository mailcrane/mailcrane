<#
.SYNOPSIS
Tests auto-queue.ps1 (#690) against a fake `gh` that answers both it and the merge.ps1 it runs: a PR
cleared at its head and green is queued; a stale clearance, wip, no fleet label, an open dependency,
red CI and a contributor's PR are not; a dry run queues nothing.

.EXAMPLE
scripts/fleet/auto-queue.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'auto-queue.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "auto-queue-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake gh: answers from JSON files in FAKE_DIR, and records merge calls.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$d = $env:FAKE_DIR
if ($args[0] -eq 'pr' -and $args[1] -eq 'list') { Get-Content -Raw (Join-Path $d 'list.json'); exit 0 }
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') { Get-Content -Raw (Join-Path $d "pr-$($args[2]).json"); exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/issues/(\d+)$') {
    $f = Join-Path $d "issue-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    exit 1
}
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'reviewThreads') { '0'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'mergeQueueEntry') {
    '{"state":"OPEN","mergeQueueEntry":{"state":"QUEUED","position":1},"autoMergeRequest":null}'; exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'merge') { Add-Content -LiteralPath (Join-Path $d 'merged.txt') -Value $all; exit 0 }
exit 1
'@

function Head([int] $N) { ('{0:x7}' -f $N) + ('0' * 33) }
$cleared = { param($n) @{ body = "**mailbot.review:** #$n $((Head $n).Substring(0, 7)) round 2: no findings, cleared." } }

# The list auto-queue reads, and what merge.ps1's `gh pr view` returns for each PR.
$list = @(
    @{ number = 1; headRefOid = (Head 1); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); body = ''; comments = @(& $cleared 1) },
    @{ number = 2; headRefOid = (Head 2); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); body = ''
        comments = @(@{ body = '**mailbot.review:** #2 1234567: no findings, cleared.' }) },
    @{ number = 3; headRefOid = (Head 3); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }, @{ name = 'wip' }); body = ''; comments = @(& $cleared 3) },
    @{ number = 4; headRefOid = (Head 4); labels = @(@{ name = 'review-cleared' }); body = ''; comments = @(& $cleared 4) },
    @{ number = 5; headRefOid = (Head 5); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); body = "Closes #50`n`nDepends on #99"; comments = @(& $cleared 5) },
    @{ number = 6; headRefOid = (Head 6); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); body = 'Depends on #98 and depends on #97'; comments = @(& $cleared 6) },
    @{ number = 7; headRefOid = (Head 7); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); body = ''; comments = @(& $cleared 7) },
    @{ number = 8; headRefOid = (Head 8); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); body = ''; comments = @(& $cleared 8) },
    # A comment from another seat naming the head doesn't count as review's.
    @{ number = 9; headRefOid = (Head 9); labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); body = ''
        comments = @(@{ body = "**mailbot.dev3:** #9 $((Head 9).Substring(0, 7)) cleared, I think" }) }
)
$list | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
function Write-Pr([int] $N, [string] $Ci = 'SUCCESS', [string] $Author = 'fleet-account') {
    @{
        number = $N; state = 'OPEN'; isDraft = $false; baseRefName = 'main'; headRefOid = (Head $N)
        labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); author = @{ login = $Author }
        files = @(@{ path = 'core/src/lib.rs' })
        statusCheckRollup = @(@{ name = 'ci-ok'; conclusion = $Ci; detailsUrl = 'https://github.com/o/n/actions/runs/1/job/1' })
        mergeable = 'MERGEABLE'
    } | ConvertTo-Json -Depth 5 -Compress | Set-Content -Encoding utf8 (Join-Path $dir "pr-$N.json")
}
foreach ($n in 1, 2, 3, 4, 5, 6, 9) { Write-Pr $n }
Write-Pr 7 -Ci 'FAILURE'
Write-Pr 8 -Author 'a-contributor'
'{"state":"open"}' | Set-Content (Join-Path $dir 'issue-99.json')
'{"state":"closed"}' | Set-Content (Join-Path $dir 'issue-98.json')
'{"state":"closed","pull_request":{"merged_at":"2026-11-28T18:00:00Z"}}' | Set-Content (Join-Path $dir 'issue-97.json')

$env:AUTO_QUEUE_GH = $fake
$env:MERGE_PS1_GH = $fake
$env:MERGE_FLEET_ACCOUNT = 'fleet-account'
$env:FAKE_DIR = $dir
try {
    $merged = Join-Path $dir 'merged.txt'
    Remove-Item -LiteralPath $merged -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $code = $LASTEXITCODE
    $queued = if (Test-Path $merged) { @(Get-Content $merged | ForEach-Object { ($_ -split ' ')[2] }) } else { @() }
    Check ($code -eq 0) "exit 0 when there are only refusals (got $code):`n$out"
    Check (($queued -join ',') -eq '1,6') "only #1 and #6 are queued (got '$($queued -join ',')'):`n$out"
    Check ((Get-Content $merged -Raw) -match "--match-head-commit $(Head 1)") 'it queues on the exact head'
    Check ($out -match '#2 skipped: review-cleared, but no mailbot.review comment clears its head') 'a clearance of another head is not enough'
    Check ($out -match '#3 skipped: labelled wip') 'wip is skipped'
    Check ($out -match '#4 skipped: no fleet label') 'a PR without the fleet label is skipped'
    Check ($out -match '#5 skipped: depends on #99, not closed yet') 'an open dependency holds it'
    Check ($out -match '#7 \| merge: #7 refused: ci-ok on the head is failure') "merge.ps1's own guards still apply (red CI)"
    Check ($out -match "#8 \| merge: #8 refused: it was opened by a-contributor, not by the fleet's account") "a contributor's PR is refused"
    Check ($out -match '#9 skipped') "another seat's comment doesn't clear it"

    Remove-Item -LiteralPath $merged -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -DryRun) -join "`n"
    Check (-not (Test-Path $merged) -and $out -match '#1 \| merge: #1 passes every check \(dry run') "a dry run queues nothing:`n$out"
} finally {
    Remove-Item Env:\AUTO_QUEUE_GH, Env:\MERGE_PS1_GH, Env:\MERGE_FLEET_ACCOUNT, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
