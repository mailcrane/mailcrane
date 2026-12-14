<#
.SYNOPSIS
Checks the workflow edits that cut CI load (#2290): Security, Fuzz and Maestro cancel an older run only for a
pull_request event; QA gate and self-review skip a push to a draft but keep ready_for_review and the dispatch
arm; Rebase fan-out skips drafts and runs when a draft turns ready.
.DESCRIPTION
Reads the workflows as text (no YAML module is needed), like ci-cancel.test.ps1.
.EXAMPLE
scripts/fleet/ci-load.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
function Read-Workflow([string] $Name) {
    [IO.File]::ReadAllText((Join-Path $PSScriptRoot "..\..\.github\workflows\$Name")) -replace "`r", ''
}
foreach ($w in 'security.yml', 'fuzz.yml', 'maestro.yml') {
    $y = Read-Workflow $w
    $lines = @($y -split "`n" | Where-Object { $_ -match '^\s*cancel-in-progress:' })
    Check ($lines.Count -eq 1 -and $lines[0] -eq "  cancel-in-progress: `${{ github.event_name == 'pull_request' }}") "$w cancels an older run only for a pull_request (got: $($lines -join ' | '))"
}

$qa = Read-Workflow 'qa-gate.yml'
Check ($qa -match '(?m)^    types: \[[^\]]*\bready_for_review\b') 'qa-gate.yml runs when a draft turns ready'
$ifBlock = [regex]::Match($qa, "(?ms)^    if: >-\n(.*?)^    # One group per PR").Groups[1].Value
Check ($ifBlock -match "github\.event_name == 'workflow_dispatch' \|\|") 'qa-gate: the dispatch arm stands alone, with no draft test'
Check ($ifBlock -match "(?s)action != 'synchronize' \|\|\s+\(github\.event\.pull_request\.draft == false &&\s+contains\(github\.event\.pull_request\.labels\.\*\.name, 'needs-qa'\)") 'qa-gate: a synchronize needs a ready PR with needs-qa'
Check (([regex]::Matches($ifBlock, 'draft')).Count -eq 1) 'qa-gate: the draft test is in the synchronize arm only'

$sr = Read-Workflow 'self-review.yml'
Check ($sr -match '(?m)^    types: \[[^\]]*\bready_for_review\b[^\]]*\bconverted_to_draft\b') 'self-review.yml still runs when a PR turns ready or draft'
Check ($sr -match "github\.event\.action != 'synchronize' \|\| github\.event\.pull_request\.draft == false") 'self-review: a push to a draft starts no run'

$rf = Read-Workflow 'rebase-fanout.yml'
Check ($rf -match '(?m)^    types: \[dequeued, enqueued, ready_for_review\]') 'rebase-fanout: a draft turning ready is checked'
Check ($rf -match 'nodes\.filter\(n => !n\.isDraft\)') 'rebase-fanout: drafts are left out'
Check ($rf -match "(?m)^  queue-ejected:\n    if: >-\n      github\.event_name == 'pull_request' &&\n      github\.event\.action != 'ready_for_review'") 'rebase-fanout: ready_for_review does not mark a PR queue-ejected'

if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
