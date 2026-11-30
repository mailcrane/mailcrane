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
| board-sync.yml  | the newest success finished over 35 min ago, or none         | 10 min                   |
| advisories.yml  | the newest success finished over 120 min ago, or none        | 30 min                   |
| nightly.yml     | never dispatched; a MISSED row after 04:00 UTC with no success created today (UTC) | n/a |

For board-sync only its `schedule` and `workflow_dispatch` runs count (#1203): a run started by a PR or
issue event writes at most 5 items, so it doesn't make the 60-write backstop look fresh.

The stale times are the cron period plus one more period, so a run that is only late isn't doubled. The
nightly publishes a test-build pre-release, and no agent publishes anything without the maintainer
(AGENTS.md, nightly.yml's header), so a missed nightly is only reported.

For each one, in this order:
- a run `queued`, `in_progress`, `waiting`, `requested` or `pending` is in flight: nothing; one in flight
  for over an hour (the nightly: 8 h) also prints a `STUCK` row;
- the newest completed run failed: a `FAILING` row and no dispatch, since a workflow that keeps failing
  would be re-run for nothing every few minutes (the lead looks at it instead);
- the newest run of any conclusion was created within the last "at most one dispatch per": nothing, so
  a failing workflow can't be dispatched in a loop;
- stale: one dispatch, always `--ref main`, and one row: `BOARD-SYNC dispatched (last success 25 min ago)`.
A `cancelled` run is neither a success nor in flight, but it counts for the dispatch gap.
`FAILING`, `STUCK` and `MISSED` rows are flags for the lead: pr-sweep counts them and exits 1.

A run list that can't be read, or a dispatch that fails, prints a `WARNING` row and the script goes on:
neither fails the sweep. Calls go through gh-call.ps1 (5xx retry, rate-limit stop with exit 3, paced
writes; rule 128): three reads and at most three writes per sweep.

Exit codes: 0 (rows say what happened), 1 when a FAILING, STUCK or MISSED row was printed, 3 when GitHub's
rate limit stopped it (gh-call.ps1).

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
    # Stale = the cron period plus one more, so a run that is only late isn't doubled.
    # Only its cron and dispatched runs count (#1203): a run started by a PR or issue event writes at most 5,
    # so it doesn't stand in for the 60-write backstop, and frequent merges mustn't keep that from running.
    # 100 runs, not 20, so a busy hour of event runs can't push every cron and dispatched run off the list.
    [pscustomobject]@{ Workflow = 'board-sync.yml'; Name = 'BOARD-SYNC'; StaleMinutes = 35; GapMinutes = 10; StuckMinutes = 60; Daily = $false; CanDispatch = $true; Events = @('schedule', 'workflow_dispatch'); Limit = 100 },
    [pscustomobject]@{ Workflow = 'advisories.yml'; Name = 'ADVISORIES'; StaleMinutes = 120; GapMinutes = 30; StuckMinutes = 60; Daily = $false; CanDispatch = $true },
    # The nightly's cron is 02:30 UTC; 04:00 leaves it time to start. It publishes a pre-release, so it is
    # reported, never dispatched (AGENTS.md: publishing is the maintainer's call).
    [pscustomobject]@{ Workflow = 'nightly.yml'; Name = 'NIGHTLY'; StaleMinutes = 0; GapMinutes = 360; StuckMinutes = 480; Daily = $true; CanDispatch = $false; After = [timespan]::FromHours(4) }
)
$inFlight = @('queued', 'in_progress', 'waiting', 'requested', 'pending')

function ConvertTo-Utc($Value) {
    if (-not $Value) { return $null }
    try { return ([datetime]$Value).ToUniversalTime() } catch { return $null }
}

# What to do for one workflow, from its runs (newest first or not: sorted here). Returns
# @{ Dispatch = bool; Why = text; Failing, Stuck, Missed = text or $null }.
function Get-KickDecision($Job, [object[]] $Runs, [datetime] $At) {
    $runs = @($Runs | Where-Object { $_ } | Sort-Object { ConvertTo-Utc $_.createdAt } -Descending)
    $failing = $null
    $stuck = $null
    $newestDone = $runs | Where-Object { "$($_.status)" -eq 'completed' } | Select-Object -First 1
    if ($newestDone -and "$($newestDone.conclusion)" -in 'failure', 'timed_out', 'startup_failure') {
        # When it ended, not when it was created.
        $endedAt = ConvertTo-Utc $(if ($newestDone.updatedAt) { $newestDone.updatedAt } else { $newestDone.createdAt })
        $ago = [int][math]::Floor(($At - $endedAt).TotalMinutes)
        $failing = "$($Job.Name) FAILING: the newest $($Job.Workflow) run ended '$($newestDone.conclusion)' $ago min ago; not dispatched."
    }
    $flying = @($runs | Where-Object { "$($_.status)" -in $inFlight })
    if ($flying.Count -gt 0) {
        $oldest = $flying | ForEach-Object { ConvertTo-Utc $_.createdAt } | Where-Object { $_ } | Sort-Object | Select-Object -First 1
        if ($oldest -and ($At - $oldest).TotalMinutes -gt $Job.StuckMinutes) {
            $stuck = "$($Job.Name) STUCK: a $($Job.Workflow) run has been queued or running for $([int][math]::Floor(($At - $oldest).TotalMinutes)) min."
        }
        return @{ Dispatch = $false; Why = 'in flight'; Failing = $failing; Stuck = $stuck; Missed = $null }
    }
    if ($failing) { return @{ Dispatch = $false; Why = 'failing'; Failing = $failing; Stuck = $null; Missed = $null } }
    $newest = $runs | Select-Object -First 1
    if ($newest) {
        $created = ConvertTo-Utc $newest.createdAt
        if ($created -and ($At - $created).TotalMinutes -lt $Job.GapMinutes) {
            return @{ Dispatch = $false; Why = 'dispatch gap'; Failing = $failing; Stuck = $null; Missed = $null }
        }
    }
    $success = $runs | Where-Object { "$($_.conclusion)" -eq 'success' }
    if ($Job.Daily) {
        if ($At.TimeOfDay -lt $Job.After) { return @{ Dispatch = $false; Why = 'too early'; Failing = $failing; Stuck = $null; Missed = $null } }
        $today = @($success | Where-Object { $c = ConvertTo-Utc $_.createdAt; $c -and $c.Date -eq $At.Date })
        if ($today.Count -gt 0) { return @{ Dispatch = $false; Why = 'fresh'; Failing = $failing; Stuck = $null; Missed = $null } }
        $last = $success | Select-Object -First 1
        $why = if ($last) { "no success today; last success $((ConvertTo-Utc $last.createdAt).ToString('yyyy-MM-dd HH:mm'))Z" } else { 'no successful run' }
        return @{ Dispatch = $true; Why = $why; Failing = $failing; Stuck = $null; Missed = $null }
    }
    $last = $success | Select-Object -First 1
    if (-not $last) { return @{ Dispatch = $true; Why = 'no successful run'; Failing = $failing; Stuck = $null; Missed = $null } }
    $finished = ConvertTo-Utc $(if ($last.updatedAt) { $last.updatedAt } else { $last.createdAt })
    $age = ($At - $finished).TotalMinutes
    if ($age -le $Job.StaleMinutes) { return @{ Dispatch = $false; Why = 'fresh'; Failing = $failing; Stuck = $null; Missed = $null } }
    return @{ Dispatch = $true; Why = "last success $([int][math]::Floor($age)) min ago"; Failing = $failing; Stuck = $null; Missed = $null }
}

$script:flagged = 0
foreach ($job in $jobs) {
    try {
      & {
        $text = Invoke-GhCall $gh @('run', 'list', '--repo', $Repo, '--workflow', $job.Workflow, '--limit', "$(if ($job.PSObject.Properties['Limit']) { $job.Limit } else { 20 })",
            '--json', 'status,conclusion,createdAt,updatedAt,event')
        $runs = $null
        # Windows PowerShell's ConvertFrom-Json emits a JSON list as one object: the ForEach-Object unrolls it.
        if ($null -ne $text) { try { $runs = @(($text | ConvertFrom-Json) | ForEach-Object { $_ }) } catch { $runs = $null } }
        if ($null -eq $runs) {
            Write-Output "$($job.Name) WARNING: can't read $($job.Workflow)'s runs; nothing dispatched."
            return
        }
        if ($job.PSObject.Properties['Events']) { $runs = @($runs | Where-Object { "$($_.event)" -in $job.Events }) }
        $decision = Get-KickDecision $job $runs $Now
        if ($decision.Failing) { Write-Output $decision.Failing; $script:flagged++ }
        if ($decision.Stuck) { Write-Output $decision.Stuck; $script:flagged++ }
        if (-not $decision.Dispatch) { return }
        if (-not $job.CanDispatch) {
            Write-Output "$($job.Name) MISSED: $($decision.Why). Not dispatched: it publishes a test-build pre-release, which is the maintainer's call; run $($job.Workflow) by hand if wanted."
            $script:flagged++
            return
        }
        $done = Invoke-GhCall $gh @('workflow', 'run', $job.Workflow, '--repo', $Repo, '--ref', 'main') -Write -Once
        if ($null -eq $done) {
            Write-Output "$($job.Name) WARNING: dispatching $($job.Workflow) failed ($($decision.Why))."
        }
        else {
            Write-Output "$($job.Name) dispatched ($($decision.Why))."
        }
      }
    }
    catch { Write-Output "$($job.Name) WARNING: $($job.Workflow) skipped: $($_.Exception.Message)" }
}
if ($flagged -gt 0) { exit 1 }
exit 0
