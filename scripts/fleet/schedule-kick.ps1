<#
.SYNOPSIS
Dispatches a schedule-only workflow whose scheduled runs GitHub dropped (#1166). pr-sweep.ps1 runs it on
every table sweep on this machine.

.DESCRIPTION
GitHub throttles or drops scheduled runs on a busy repository: board-sync's */15 schedule ran 3 times in
24 h on 29-30 Nov, advisories (hourly) had a 6 h 46 min gap, and the 30 Nov 02:30 nightly never ran. So
the lead's sweep checks each workflow below and runs it by hand (`gh workflow run <file> --ref main`) when
its last success is stale. The cron stays as the backup.

| Workflow        | Stale when                                                  | At most one dispatch per |
|-----------------|-------------------------------------------------------------|--------------------------|
| board-sync.yml  | the newest success finished over 20 min ago, or none         | 10 min                   |
| advisories.yml  | the newest success finished over 90 min ago, or none         | 30 min                   |
| nightly.yml     | after 03:00 UTC, no success created today (UTC)              | 6 h                      |

For each one, in this order:
- a run `queued`, `in_progress`, `waiting`, `requested` or `pending` is in flight: nothing;
- the newest run of any conclusion was created within the last "at most one dispatch per": nothing, so
  a failing workflow can't be dispatched in a loop;
- stale: one dispatch, always `--ref main`, and one row: `BOARD-SYNC dispatched (last success 25 min ago)`.
A `cancelled` run is neither a success nor in flight, but it counts for the dispatch gap. A newest run
that failed prints a `FAILING` row of its own (a flag for the lead), dispatched or not.

A run list that can't be read, or a dispatch that fails, prints a `WARNING` row and the script goes on:
it never fails the sweep. Calls go through gh-call.ps1 (5xx retry, rate-limit stop with exit 3, paced
writes; rule 128): three reads and at most three writes per sweep.

Exit codes: 0 (rows say what happened), 3 when GitHub's rate limit stopped it (gh-call.ps1).

For the tests: -Now the time to judge by, and $env:SCHEDULE_KICK_GH a script standing in for gh.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Repo = 'mailcrane/mailcrane',
    [datetime] $Now = [datetime]::UtcNow
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gh-call.ps1')
$gh = if ($env:SCHEDULE_KICK_GH) { $env:SCHEDULE_KICK_GH } else { 'gh' }
$Now = $Now.ToUniversalTime()

$jobs = @(
    [pscustomobject]@{ Workflow = 'board-sync.yml'; Name = 'BOARD-SYNC'; StaleMinutes = 20; GapMinutes = 10; Daily = $false },
    [pscustomobject]@{ Workflow = 'advisories.yml'; Name = 'ADVISORIES'; StaleMinutes = 90; GapMinutes = 30; Daily = $false },
    # The nightly's cron is 02:30 UTC; by 03:00 it has started if GitHub ran it.
    [pscustomobject]@{ Workflow = 'nightly.yml'; Name = 'NIGHTLY'; StaleMinutes = 0; GapMinutes = 360; Daily = $true; After = [timespan]::FromHours(3) }
)
$inFlight = @('queued', 'in_progress', 'waiting', 'requested', 'pending')

function ConvertTo-Utc($Value) {
    if (-not $Value) { return $null }
    try { return ([datetime]$Value).ToUniversalTime() } catch { return $null }
}

# What to do for one workflow, from its runs (newest first or not: sorted here). Returns
# @{ Dispatch = bool; Why = text; Failing = text or $null }.
function Get-KickDecision($Job, [object[]] $Runs, [datetime] $At) {
    $runs = @($Runs | Where-Object { $_ } | Sort-Object { ConvertTo-Utc $_.createdAt } -Descending)
    $failing = $null
    $newestDone = $runs | Where-Object { "$($_.status)" -eq 'completed' } | Select-Object -First 1
    if ($newestDone -and "$($newestDone.conclusion)" -in 'failure', 'timed_out', 'startup_failure') {
        $ago = [int][math]::Floor(($At - (ConvertTo-Utc $newestDone.createdAt)).TotalMinutes)
        $failing = "$($Job.Name) FAILING: the newest $($Job.Workflow) run ended '$($newestDone.conclusion)' $ago min ago."
    }
    if (@($runs | Where-Object { "$($_.status)" -in $inFlight }).Count -gt 0) {
        return @{ Dispatch = $false; Why = 'in flight'; Failing = $failing }
    }
    $newest = $runs | Select-Object -First 1
    if ($newest) {
        $created = ConvertTo-Utc $newest.createdAt
        if ($created -and ($At - $created).TotalMinutes -lt $Job.GapMinutes) {
            return @{ Dispatch = $false; Why = 'dispatch gap'; Failing = $failing }
        }
    }
    $success = $runs | Where-Object { "$($_.conclusion)" -eq 'success' }
    if ($Job.Daily) {
        if ($At.TimeOfDay -lt $Job.After) { return @{ Dispatch = $false; Why = 'too early'; Failing = $failing } }
        $today = @($success | Where-Object { $c = ConvertTo-Utc $_.createdAt; $c -and $c.Date -eq $At.Date })
        if ($today.Count -gt 0) { return @{ Dispatch = $false; Why = 'fresh'; Failing = $failing } }
        $last = $success | Select-Object -First 1
        $why = if ($last) { "no success today; last success $((ConvertTo-Utc $last.createdAt).ToString('yyyy-MM-dd HH:mm'))Z" } else { 'no successful run' }
        return @{ Dispatch = $true; Why = $why; Failing = $failing }
    }
    $last = $success | Select-Object -First 1
    if (-not $last) { return @{ Dispatch = $true; Why = 'no successful run'; Failing = $failing } }
    $finished = ConvertTo-Utc $(if ($last.updatedAt) { $last.updatedAt } else { $last.createdAt })
    $age = ($At - $finished).TotalMinutes
    if ($age -le $Job.StaleMinutes) { return @{ Dispatch = $false; Why = 'fresh'; Failing = $failing } }
    return @{ Dispatch = $true; Why = "last success $([int][math]::Floor($age)) min ago"; Failing = $failing }
}

foreach ($job in $jobs) {
    $text = Invoke-GhCall $gh @('run', 'list', '--repo', $Repo, '--workflow', $job.Workflow, '--limit', '20',
        '--json', 'status,conclusion,createdAt,updatedAt')
    $runs = $null
    # Windows PowerShell's ConvertFrom-Json emits a JSON list as one object: the ForEach-Object unrolls it.
    if ($null -ne $text) { try { $runs = @(($text | ConvertFrom-Json) | ForEach-Object { $_ }) } catch { $runs = $null } }
    if ($null -eq $runs) {
        Write-Output "$($job.Name) WARNING: can't read $($job.Workflow)'s runs; nothing dispatched."
        continue
    }
    $decision = Get-KickDecision $job $runs $Now
    if ($decision.Failing) { Write-Output $decision.Failing }
    if (-not $decision.Dispatch) { continue }
    $done = Invoke-GhCall $gh @('workflow', 'run', $job.Workflow, '--repo', $Repo, '--ref', 'main') -Write -Once
    if ($null -eq $done) {
        Write-Output "$($job.Name) WARNING: dispatching $($job.Workflow) failed ($($decision.Why))."
    }
    else {
        Write-Output "$($job.Name) dispatched ($($decision.Why))."
    }
}
exit 0
