<#
.SYNOPSIS
Tests board-sync.yml's triggers (#1203): it runs on the PR and issue state changes the board shows, in one
queued concurrency group, with the cron kept as the backstop.

.DESCRIPTION
Reads .github/workflows/board-sync.yml as text (no YAML module on the runners' pwsh) and checks:
- pull_request_target with exactly closed, reopened, ready_for_review and converted_to_draft, and issues
  with exactly closed and reopened: no opened, edited, labeled or synchronize, which made about 130 runs an
  hour before #1031;
- the cron and workflow_dispatch are still there;
- one concurrency group, not keyed by the event's number, with cancel-in-progress false: GitHub keeps one
  run going and one queued, and a newer event replaces the queued one, so a burst makes at most two runs;
- an event run reconciles the whole board (no BOARD_SYNC_ITEM), since a replaced queued run would drop
  its item, and passes a smaller -MaxWrites;
- the PR's code is never checked out (main only) and no event field reaches a `run:` line.

.EXAMPLE
scripts/fleet/board-sync-triggers.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$yaml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\.github\workflows\board-sync.yml')) -replace "`r", ''
# Comments dropped, so prose about old triggers can't satisfy a check.
$code = ($yaml -split "`n" | ForEach-Object { $_ -replace '(^|\s)#.*$', '' }) -join "`n"

function Get-Types([string] $Event) {
    if ($code -notmatch "(?m)^  ${Event}:\s*\n\s+types:\s*\[([^\]]*)\]") { return $null }
    return @($Matches[1] -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ } | Sort-Object)
}

$prTypes = Get-Types 'pull_request_target'
Check ($null -ne $prTypes -and ($prTypes -join ',') -eq 'closed,converted_to_draft,ready_for_review,reopened') "pull_request_target types are closed, reopened, ready_for_review, converted_to_draft (got $($prTypes -join ','))"
$issueTypes = Get-Types 'issues'
Check ($null -ne $issueTypes -and ($issueTypes -join ',') -eq 'closed,reopened') "issues types are closed, reopened (got $($issueTypes -join ','))"
Check ($code -notmatch '(?m)^  pull_request:') 'no plain pull_request trigger (a fork PR gets no secrets, so it could not sync)'
Check ($code -match '(?m)^  schedule:\s*\n\s+- cron:') 'the cron stays as the backstop'
Check ($code -match '(?m)^  workflow_dispatch:') 'workflow_dispatch stays (schedule-kick, by hand)'

Check ($code -match '(?m)^concurrency:\s*\n\s+group:\s*board-sync\s*\n\s+cancel-in-progress:\s*false\s*$') 'one concurrency group, board-sync, with cancel-in-progress false'
Check ($code -notmatch 'group:.*\$\{\{') 'the group is not keyed by the event (that would run every event in parallel)'

Check ($code -notmatch 'BOARD_SYNC_ITEM') 'no BOARD_SYNC_ITEM: a queued run a newer event replaced would lose its item'
Check ($code -match "-MaxWrites") 'an event run passes its own -MaxWrites'
Check ($code -match '(?m)^\s+ref:\s*main\s*$') 'it checks out main'
Check ($code -notmatch 'github\.event\.pull_request\.head|github\.head_ref') "nothing from the PR's head is checked out or read"
$runs = [regex]::Matches($code, '(?ms)^( +)run:[ ]*\|?[ ]*\n?(.*?)(?=^\1\S|\z)') | ForEach-Object { $_.Value }
Check (@($runs | Where-Object { $_ -match '\$\{\{\s*github\.event' }).Count -eq 0) 'no github.event field is expanded inside a run: block'

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
