<#
.SYNOPSIS
Checks ci.yml's fast fail (#1108): every build job ci-ok needs has a cancel-on-<job> sibling that runs
only when that job failed, holds actions: write, and checks out nothing; and no job polls for failures.
.DESCRIPTION
Reads .github/workflows/ci.yml as text (no YAML module is needed): ci-ok's `needs:` line names the build
jobs, apart from `changes`. A new build job added to ci-ok without its sibling fails here, so a failure in
it can't leave the rest of the run going for nothing.
.EXAMPLE
scripts/fleet/ci-cancel.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
$yaml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\.github\workflows\ci.yml')) -replace "`r", ''

# A job's block: from "  <name>:" to the next job (two-space indented name) or the end.
function Get-Job([string] $Name) {
    $m = [regex]::Match($yaml, "(?ms)^  $([regex]::Escape($Name)):[ \t]*(?:#[^\n]*)?\n(.*?)(?=^  [a-z][a-z0-9-]*:[ \t]*(?:#[^\n]*)?\n|\z)")
    if ($m.Success) { return $m.Groups[1].Value }
    return $null
}

$ciOk = Get-Job 'ci-ok'
Check ($null -ne $ciOk) 'ci.yml has a ci-ok job'
$needs = [regex]::Match("$ciOk", '(?m)^    needs: \[([^\]]+)\]')
Check $needs.Success "ci-ok's needs is one [a, b] line"
$builds = @($needs.Groups[1].Value -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ -and $_ -ne 'changes' })
Check ($builds.Count -ge 7) "ci-ok needs the build jobs (got $($builds -join ', '))"
# #1016: advisories is a merge condition (in ci-ok's needs) but has no cancel-on job: a new RustSec advisory
# is red on every open PR at once, and must not cancel the other jobs of unrelated PRs.
$noCancel = @('advisories')
foreach ($job in $builds | Where-Object { $_ -notin $noCancel }) {
    $sibling = Get-Job "cancel-on-$job"
    Check ($null -ne $sibling) "$job has a cancel-on-$job job"
    if ($null -eq $sibling) { continue }
    Check ($sibling -match "(?m)^    needs: $([regex]::Escape($job))\s*$") "cancel-on-$job needs $job"
    Check ($sibling -match "(?m)^    if: failure\(\) && needs\.$([regex]::Escape($job))\.result == 'failure' && github\.event_name != 'push'\s*$") "cancel-on-$job runs only when $job itself failed, never on a push"
    Check ($sibling -match '(?m)^      actions: write\s*$') "cancel-on-$job may cancel the run"
    Check ($sibling -notmatch 'actions/checkout' -and $sibling -notmatch 'cargo|gradle|pwsh -File') "cancel-on-$job checks out and runs nothing of the PR's"
    Check ($sibling -match '(?s)::error title=Failed: .*?gh run cancel "\$RUN" --repo "\$REPO" \|\|\s*echo "::warning::') "cancel-on-$job says it before cancelling (the cancel stops it), and a fork's refusal is a warning"
    Check ($sibling -match 'if \[ "\$left" = 0 \]; then') "cancel-on-$job skips the cancel when no other build is running"
}
foreach ($job in $noCancel) {
    Check ($job -in $builds) "ci-ok needs $job (an unhandled advisory blocks a merge)"
    Check ($null -eq (Get-Job "cancel-on-$job")) "$job has no cancel-on-$job job, so its failure cancels nothing"
}
$advisories = Get-Job 'advisories'
Check ($null -ne $advisories) 'ci.yml has an advisories job of its own'
Check ("$advisories" -match '(?m)^      - run: cargo xtask ci --strict --only advisories\s*$') 'the advisories job runs only the advisories step'
Check ("$advisories" -match "(?m)^    if: needs\.changes\.outputs\.lint == 'true'\s*$") 'the advisories job runs when lint does'
$lintJob = Get-Job 'lint'
Check ("$lintJob" -notmatch '(?m)^      - run: cargo xtask ci .*\badvisories\b') 'the lint job no longer runs advisories (it would be counted twice, and cancel the run)'
# And the other way round: a build job with a cancel-on-<job> sibling is one ci-ok needs. ci-ok's step judges
# only its needs, so a build left out of them could fail and still merge (#1616 self-review).
foreach ($m in [regex]::Matches($yaml, '(?m)^  cancel-on-([a-z0-9-]+):')) {
    Check ($m.Groups[1].Value -in $builds) "ci-ok needs $($m.Groups[1].Value), which has a cancel-on job"
}
# No permissions map repeats a key: GitHub rejects the whole workflow then, and CI doesn't run at all
# (#1108 self-review).
foreach ($block in [regex]::Matches($yaml, '(?m)^(\s+)permissions:\s*\n((?:\1  (?:#[^\n]*|[a-z-]+: [a-z]+)\s*\n)+)')) {
    $keys = @([regex]::Matches($block.Groups[2].Value, '(?m)^\s+([a-z-]+):') | ForEach-Object { $_.Groups[1].Value })
    $dupes = @($keys | Group-Object | Where-Object { $_.Count -gt 1 } | ForEach-Object { $_.Name })
    Check ($dupes.Count -eq 0) "a permissions map repeats $($dupes -join ', ')"
}
# The old watcher is gone: no job polls the jobs API in a loop.
Check ($null -eq (Get-Job 'fast-fail')) 'the polling fast-fail job is gone'
Check ($yaml -notmatch 'while :; do') 'no job loops polling'
# Auto-ready is its own job, so ci-ok, which runs pr_checks.py on PR data in merge groups, holds no write
# scope (#1121 review).
$autoReady = Get-Job 'auto-ready'
Check ($null -ne $autoReady -and $autoReady -match '(?m)^    needs: ready-gate\s*$') 'auto-ready is a job of its own after ready-gate'
Check ("$autoReady" -match "needs\.ready-gate\.result == 'success'") 'auto-ready acts only on a passed ready-gate'
# #1616: ready-gate is ci-ok's check on ci-ok's needs without the Windows jobs, through the same step
# (one anchor), and needs no job that waits on review, QA or ready; ci-ok still needs Windows.
$windowsJobs = @('windows', 'windows-lint')
$readyGate = Get-Job 'ready-gate'
Check ($null -ne $readyGate) 'ci.yml has a ready-gate job'
$gateNeeds = [regex]::Match("$readyGate", '(?m)^    needs: \[([^\]]+)\]')
Check $gateNeeds.Success "ready-gate's needs is one [a, b] line"
$gateJobs = @($gateNeeds.Groups[1].Value -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$ciOkJobs = @($needs.Groups[1].Value -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
foreach ($w in $windowsJobs) {
    Check ($w -in $ciOkJobs) "ci-ok still needs $w"
    Check ($w -notin $gateJobs) "ready-gate doesn't wait for $w"
}
$expected = @($ciOkJobs | Where-Object { $_ -notin $windowsJobs })
Check (($gateJobs -join ',') -eq ($expected -join ',')) "ready-gate needs ci-ok's jobs but Windows (got $($gateJobs -join ', '), expected $($expected -join ', '))"
Check ("$readyGate" -match '(?m)^    if: always\(\)\s*$') 'ready-gate runs whatever its jobs did, as ci-ok does'
Check ("$ciOk" -match '(?m)^      - &every-needed-job-passed\s*$') "ci-ok's check step is the shared anchor"
Check ("$readyGate" -match '(?m)^      - \*every-needed-job-passed\s*$') 'ready-gate runs the same step (the alias), not a copy'
foreach ($job in $windowsJobs + $expected) {
    Check ($job -eq 'changes' -or "$ciOk" -match "(?m)^\s+(\S+ \| )*$([regex]::Escape($job))( \| \S+)*\) echo [a-z]+ ;;") "the shared step knows which output of changes decides $job"
}
Check ("$autoReady" -match '- name: Mark a green fleet draft ready') 'the auto-ready job has its step'
$ciOkPerms = [regex]::Match("$ciOk", '(?ms)^    permissions:\n(.*?)^    steps:')
Check ($ciOkPerms.Success -and $ciOkPerms.Groups[1].Value -notmatch '(?m)^      (contents|pull-requests): write') "ci-ok holds no contents or pull-requests write"
Check ($yaml -match "startswith\(`"cancel-on-`"\) \| not") "ci-ok's cancelled list leaves the cancel jobs out"
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
