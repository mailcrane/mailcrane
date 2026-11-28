<#
.SYNOPSIS
Tests merge.ps1 (#628) against a fake `gh`: each refusal (draft, red CI, an
open thread, a wrong base, android/ without QA, the head moved, not the
fleet's PR, a conflict), a dry run, and a real queue with its reported state.

.EXAMPLE
scripts/fleet/merge.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$merge = Join-Path $PSScriptRoot 'merge.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "merge-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0

# The fake gh: answers from environment variables, and records a merge call.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') { $env:FAKE_PR; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { 'fleet-account'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/actions/runs/4242/jobs') { $env:FAKE_JOBS; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'reviewThreads') { $env:FAKE_THREADS; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'mergeQueueEntry') { $env:FAKE_STATE; exit 0 }
if ($args[0] -eq 'pr' -and $args[1] -eq 'merge') {
    Set-Content -LiteralPath (Join-Path $env:FAKE_DIR 'merged.txt') -Value $all
    exit 0
}
exit 1
'@

function New-Pr {
    param([bool] $Draft = $false, [string] $Base = 'main', [string[]] $Labels = @('fleet'),
        [string] $Author = 'fleet-account', [string] $Ci = 'SUCCESS', [string[]] $Files = @('core/src/lib.rs'),
        [string] $Mergeable = 'MERGEABLE', [string] $State = 'OPEN')
    [pscustomobject]@{
        number = 7; state = $State; isDraft = $Draft; baseRefName = $Base
        headRefOid = 'abcdef1234567890abcdef1234567890abcdef12'
        labels = @($Labels | ForEach-Object { @{ name = $_ } })
        author = @{ login = $Author }
        files = @($Files | ForEach-Object { @{ path = $_ } })
        statusCheckRollup = @(@{ name = 'linux'; conclusion = 'SUCCESS' },
            @{ name = 'ci-ok'; conclusion = $Ci; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/4242/job/1' },
            @{ name = 'ci-ok'; conclusion = 'SUCCESS' })
        mergeable = $Mergeable
    } | ConvertTo-Json -Depth 5 -Compress
}

# Runs merge.ps1 in its own process (it calls exit) and checks the exit code and a line of its output.
function Test-Merge([string] $What, [string] $Pr, [int] $Code, [string] $Expect, [string[]] $Extra = @(),
    [string] $Threads = '0', [string] $State = '{"state":"OPEN","mergeQueueEntry":{"state":"QUEUED","position":2},"autoMergeRequest":null}') {
    $env:MERGE_PS1_GH = $fake
    $env:FAKE_DIR = $dir
    $env:FAKE_PR = $Pr
    $env:FAKE_THREADS = $Threads
    $env:FAKE_STATE = $State
    Remove-Item -LiteralPath (Join-Path $dir 'merged.txt') -ErrorAction SilentlyContinue
    if ($Extra -notcontains '-ReviewedHead') { $Extra = @('-ReviewedHead', 'abcdef1') + $Extra }
    $out = (& powershell -NoProfile -File $merge -Pr 7 @Extra) -join "`n"
    $exit = $LASTEXITCODE
    $queued = Test-Path -LiteralPath (Join-Path $dir 'merged.txt')
    if ($exit -ne $Code -or $out -notmatch $Expect -or ($Code -eq 2 -and $queued)) {
        Write-Host "FAIL: $What (exit $exit, queued $queued):`n$out" -ForegroundColor Red
        $script:failed++
    }
}

try {
    Test-Merge 'draft' (New-Pr -Draft $true) 2 'is a draft'
    $env:FAKE_JOBS = ''
    Test-Merge 'red CI' (New-Pr -Ci 'FAILURE') 2 'ci-ok on the head is failure'
    # The fast fail marks the failed job cancelled; the refusal still names the step (#681).
    $env:FAKE_JOBS = 'test > Run the core tests'
    Test-Merge 'red CI names the first failed step' (New-Pr -Ci 'CANCELLED') 2 'is cancelled, not success\. First failed step: test > Run the core tests\.'
    $env:FAKE_JOBS = ''
    Test-Merge 'CI still running' (New-Pr -Ci '') 2 'ci-ok on the head is'
    Test-Merge 'open thread' (New-Pr) 2 '1 review thread' -Threads '1'
    Test-Merge 'wrong base' (New-Pr -Base 'feature-x') 2 "base is 'feature-x'"
    Test-Merge 'android/ without QA' (New-Pr -Files @('android/app/src/main/A.kt', 'core/x.rs')) 2 'under android/ and has neither'
    Test-Merge 'head moved' (New-Pr) 2 'the head moved' -Extra @('-ReviewedHead', '1234567')
    Test-Merge 'no fleet label' (New-Pr -Labels @()) 2 'no fleet label'
    Test-Merge 'a person''s PR' (New-Pr -Author 'someone-else') 2 'opened by someone-else'
    # #609: Renovate's PRs pass only with the dependencies label.
    Test-Merge 'Renovate with dependencies' (New-Pr -Author 'app/renovate' -Labels @('fleet', 'dependencies')) 0 'a Renovate dependency PR' -Extra @('-DryRun')
    Test-Merge 'Renovate without dependencies' (New-Pr -Author 'app/renovate') 2 'app/renovate without the dependencies label'
    Test-Merge 'conflict' (New-Pr -Mergeable 'CONFLICTING') 2 'merge conflict'
    Test-Merge 'closed' (New-Pr -State 'CLOSED') 2 'is closed'
    Test-Merge 'dry run' (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun')
    # -ReviewedHead is required: without it, nothing stops a merge of a head review never saw.
    $env:MERGE_PS1_GH = $fake
    $env:FAKE_PR = (New-Pr)
    & powershell -NoProfile -NonInteractive -File $merge -Pr 7 -DryRun 2>&1 | Out-Null
    if ($LASTEXITCODE -eq 0) {
        Write-Host 'FAIL: ran without -ReviewedHead' -ForegroundColor Red
        $failed++
    }

    # android/ with QA, the reviewed head given by its start: queued, and the real queue state is printed.
    Test-Merge 'queued' (New-Pr -Files @('android/app/src/main/A.kt') -Labels @('fleet', 'qa-verified')) 0 'in the merge queue: queued, position 2' -Extra @('-ReviewedHead', 'abcdef1')
    $call = Get-Content -LiteralPath (Join-Path $dir 'merged.txt') -ErrorAction SilentlyContinue
    if ("$call" -notmatch '--auto --match-head-commit abcdef1234567890abcdef1234567890abcdef12' -or "$call" -match '--squash') {
        Write-Host "FAIL: the merge call was '$call'" -ForegroundColor Red
        $failed++
    }
    # A request that didn't take is an error, not a "queued" line (rule 46).
    Test-Merge 'request not taken' (New-Pr) 1 "didn't take" -State '{"state":"OPEN","mergeQueueEntry":null,"autoMergeRequest":null}'
} finally {
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item Env:\MERGE_PS1_GH, Env:\FAKE_DIR, Env:\FAKE_PR, Env:\FAKE_THREADS, Env:\FAKE_STATE -ErrorAction SilentlyContinue
}

if ($failed -gt 0) {
    Write-Host "$failed check(s) failed" -ForegroundColor Red
    exit 1
}
Write-Output 'ok'
exit 0
