<#
.SYNOPSIS
Tests schedule-kick.ps1 (#1166) with a fake gh: each workflow's run list comes from a JSON file, and each
dispatch is logged instead of run. Nothing reaches GitHub.

- board-sync: only schedule and dispatch runs count, not PR or issue event runs (#1203); success 40 min ago dispatches; 5 min ago doesn't; a run in progress with a success 3 h ago
  doesn't (over an hour in flight is a STUCK row); no runs at all dispatches; a newest completed run that
  failed is never dispatched, only a FAILING row; a cancelled run is neither a success nor in flight; an
  unreadable list is a WARNING row and no dispatch; a dispatch gh refuses is a WARNING row.
- advisories: success 2.5 h ago dispatches, 40 min ago doesn't.
- nightly: never dispatched (it publishes); no success today after 04:00 UTC is a MISSED row; before 04:00
  nothing; a success today nothing; FAILING and STUCK (over 8 h) rows.
- Every dispatch is `--ref main`; the script exits 1 for a FAILING, STUCK or MISSED row, else 0.
- pr-sweep: -NoBoardSync is a known switch, and -Json never runs the kick.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

$dir = Join-Path ([IO.Path]::GetTempPath()) "schedule-kick-test-$PID"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$log = Join-Path $dir 'dispatch.log'
# The fake gh: `run list --workflow X` prints runs-X (or fails when the file holds 'FAIL'); `workflow run X`
# logs its arguments, or fails when refuse-X exists.
$fakeGh = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value @"
`$dir = '$dir'
if (`$args[0] -eq 'run' -and `$args[1] -eq 'list') {
    `$wf = `$args[[array]::IndexOf(`$args, '--workflow') + 1]
    `$file = Join-Path `$dir "runs-`$wf"
    if (-not (Test-Path -LiteralPath `$file)) { '[]'; exit 0 }
    `$text = Get-Content -Raw -LiteralPath `$file
    if (`$text.Trim() -eq 'FAIL') { exit 1 }
    # --limit, as gh does: the newest N (the files list newest first).
    `$limit = [int]`$args[[array]::IndexOf(`$args, '--limit') + 1]
    `$all = @((`$text | ConvertFrom-Json) | ForEach-Object { `$_ })
    ConvertTo-Json -InputObject @(`$all | Select-Object -First `$limit) -Depth 5; exit 0
}
if (`$args[0] -eq 'workflow' -and `$args[1] -eq 'run') {
    if (Test-Path -LiteralPath (Join-Path `$dir "refuse-`$(`$args[2])")) { exit 1 }
    Add-Content -LiteralPath '$log' -Value (`$args -join ' ')
    exit 0
}
exit 1
"@

$now = [datetime]::Parse('2026-11-30T10:00:00Z').ToUniversalTime()
function Run([string] $Status, [string] $Conclusion, [double] $MinutesAgo, [double] $Took = 1, [string] $Event = 'schedule') {
    $created = $now.AddMinutes(-$MinutesAgo)
    [pscustomobject]@{
        status = $Status; conclusion = $Conclusion; event = $Event
        createdAt = $created.ToString('yyyy-MM-ddTHH:mm:ssZ')
        updatedAt = $created.AddMinutes($Took).ToString('yyyy-MM-ddTHH:mm:ssZ')
    }
}
function Set-Runs([string] $Workflow, $Runs) {
    $file = Join-Path $dir "runs-$Workflow"
    if ($Runs -is [string]) { Set-Content -LiteralPath $file -Value $Runs -Encoding utf8; return }
    ConvertTo-Json -InputObject @($Runs) -Depth 5 | Set-Content -LiteralPath $file -Encoding utf8
}
# Fresh advisories and nightly unless a case sets them, so a case sees only board-sync's rows.
function Reset-All {
    Get-ChildItem -LiteralPath $dir -Filter 'runs-*' | Remove-Item -Force
    Get-ChildItem -LiteralPath $dir -Filter 'refuse-*' | Remove-Item -Force
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    Set-Runs 'advisories.yml' @((Run 'completed' 'success' 30))
    Set-Runs 'nightly.yml' @((Run 'completed' 'success' 450))
}
$script = Join-Path $PSScriptRoot 'schedule-kick.ps1'
function Invoke-Kick([datetime] $At = $now) {
    $env:SCHEDULE_KICK_GH = $fakeGh
    $env:FLEET_GH_RETRY_SECONDS = '0'
    try {
        $out = & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File $script -Now $At.ToString('o')
        $code = $LASTEXITCODE
    }
    finally { Remove-Item Env:\SCHEDULE_KICK_GH, Env:\FLEET_GH_RETRY_SECONDS -ErrorAction SilentlyContinue }
    $dispatched = @(if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log })
    [pscustomobject]@{ Out = (@($out) -join "`n"); Code = $code; Dispatched = $dispatched }
}
function Board([object] $R) { @($R.Dispatched | Where-Object { $_ -match 'board-sync\.yml' }).Count }

try {
    # Success 40 min ago: one dispatch, its row, --ref main.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 41))
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -match 'BOARD-SYNC dispatched \(last success 40 min ago\)') "40 min: one dispatch and its row (got $(Board $r)): $($r.Out)"
    Check ($r.Dispatched -match '--ref main' -and $r.Code -eq 0) "the dispatch is --ref main, exit 0 (got $($r.Code)): $($r.Dispatched)"
    Check ($r.Dispatched.Count -eq 1) "fresh advisories and nightly aren't dispatched (got $($r.Dispatched -join '; '))"

    # #1203: an event run's success 5 min ago doesn't make board-sync fresh; only schedule and dispatch runs
    # count, so the stale schedule success 40 min ago dispatches.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5 -Event 'pull_request_target'), (Run 'completed' 'success' 7 -Event 'issues'), (Run 'completed' 'success' 41))
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -match 'last success 40 min ago') "event runs don't count (got $(Board $r)): $($r.Out)"
    # Board-sync's list is read 100 deep, so 20 event runs can't hide the schedule runs.
    Reset-All; Set-Runs 'board-sync.yml' (@(1..25 | ForEach-Object { Run 'completed' 'success' $_ -Event 'pull_request_target' }) + @(Run 'completed' 'success' 26))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0) "a schedule success behind 25 event runs is still seen (got $(Board $r)): $($r.Out)"
    # A dispatched run counts like a scheduled one.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5 -Event 'workflow_dispatch'))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0) "a dispatched success 5 min ago is fresh (got $(Board $r)): $($r.Out)"

    # Success 5 min ago: nothing, and no row.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0 -and $r.Out -notmatch 'BOARD-SYNC') "5 min: nothing (got $(Board $r)): $($r.Out)"

    # In progress, the last success 3 h ago: nothing.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'in_progress' '' 2), (Run 'completed' 'success' 180))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0) "in progress: nothing (got $(Board $r)): $($r.Out)"
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'queued' '' 30), (Run 'completed' 'success' 180))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0) "queued: nothing (got $(Board $r)): $($r.Out)"

    # No runs at all: one dispatch.
    Reset-All; Set-Runs 'board-sync.yml' @()
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -match 'BOARD-SYNC dispatched \(no successful run\)') "no runs: one dispatch (got $(Board $r)): $($r.Out)"

    # The newest run failed 4 min ago: inside the 10-minute gap, nothing, but a FAILING row.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'failure' 4), (Run 'completed' 'success' 180))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0 -and $r.Out -match 'BOARD-SYNC FAILING') "failure 4 min ago: nothing, a FAILING row (got $(Board $r)): $($r.Out)"
    Check ($r.Code -eq 1) "a FAILING row exits 1 (got $($r.Code))"
    # 12 min ago, past the gap: still not dispatched while the newest completed run is red; the row says when it ended.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'failure' 12), (Run 'completed' 'success' 180))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0 -and $r.Out -match "BOARD-SYNC FAILING: .*ended 'failure' 11 min ago") "failure 12 min ago: not dispatched, FAILING (got $(Board $r)): $($r.Out)"
    # A red run followed by a success: dispatched when stale, no FAILING row.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 50), (Run 'completed' 'failure' 90))
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -notmatch 'FAILING' -and $r.Code -eq 0) "red long ago, success since, now stale: dispatched (got $(Board $r)): $($r.Out)"
    # In flight for 3 h: a STUCK row, exit 1, no dispatch.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'in_progress' '' 180), (Run 'completed' 'success' 300))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0 -and $r.Out -match 'BOARD-SYNC STUCK: .*180 min' -and $r.Code -eq 1) "stuck in flight: a STUCK row, exit 1 (got $(Board $r), $($r.Code)): $($r.Out)"
    # In flight for 5 min: nothing at all.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'queued' '' 5), (Run 'completed' 'success' 300))
    $r = Invoke-Kick
    Check ($r.Out -notmatch 'STUCK' -and $r.Code -eq 0) "in flight 5 min: no STUCK row (got $($r.Code)): $($r.Out)"

    # A cancelled run 15 min ago, the success before it 40 min ago: not in flight, not a success: dispatched.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'cancelled' 15), (Run 'completed' 'success' 41))
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -notmatch 'FAILING') "cancelled: dispatched, no FAILING row (got $(Board $r)): $($r.Out)"
    # A cancelled run 3 min ago still holds the dispatch gap.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'cancelled' 3), (Run 'completed' 'success' 41))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0) "cancelled 3 min ago: the gap holds (got $(Board $r)): $($r.Out)"

    # An unreadable list: a WARNING row, nothing dispatched, exit 0; the others still checked.
    Reset-All; Set-Runs 'board-sync.yml' 'FAIL'; Set-Runs 'advisories.yml' @((Run 'completed' 'success' 150))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0 -and $r.Out -match "BOARD-SYNC WARNING: can't read" -and $r.Code -eq 0) "unreadable list: a warning row, exit 0 (got $(Board $r), $($r.Code)): $($r.Out)"
    Check ($r.Out -match 'ADVISORIES dispatched \(last success 149 min ago\)') "advisories still checked after a warning: $($r.Out)"
    Reset-All; Set-Runs 'board-sync.yml' 'not json {'
    $r = Invoke-Kick
    Check ((Board $r) -eq 0 -and $r.Out -match 'BOARD-SYNC WARNING' -and $r.Code -eq 0) "a list that isn't JSON: a warning row (got $(Board $r)): $($r.Out)"

    # A refused dispatch: a WARNING row, exit 0.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 60))
    New-Item -ItemType File -Path (Join-Path $dir 'refuse-board-sync.yml') | Out-Null
    $r = Invoke-Kick
    Check ($r.Out -match 'BOARD-SYNC WARNING: dispatching board-sync.yml failed' -and $r.Out -notmatch 'BOARD-SYNC dispatched' -and $r.Code -eq 0) "refused dispatch: a warning row (got $($r.Code)): $($r.Out)"

    # Advisories: 40 min old is fresh.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5)); Set-Runs 'advisories.yml' @((Run 'completed' 'success' 40))
    $r = Invoke-Kick
    Check ($r.Dispatched.Count -eq 0) "advisories 40 min old: nothing (got $($r.Dispatched -join '; '))"

    # The nightly publishes a pre-release, so it is never dispatched: yesterday's success only, at 10:00: a MISSED row, exit 1.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5)); Set-Runs 'nightly.yml' @((Run 'completed' 'success' (24 * 60 + 450)))
    $r = Invoke-Kick
    Check (@($r.Dispatched | Where-Object { $_ -match 'nightly' }).Count -eq 0 -and $r.Out -match 'NIGHTLY MISSED: no success today; last success 2026-11-29 02:30Z' -and $r.Code -eq 1) "nightly missing today: a MISSED row, never dispatched (got $($r.Code)): $($r.Out) / $($r.Dispatched -join '; ')"
    $early = $now.Date.AddHours(3).AddMinutes(50)
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    $r = Invoke-Kick -At $early
    Check ($r.Out -notmatch 'NIGHTLY' -and $r.Dispatched.Count -eq 0) "before 04:00 UTC: no NIGHTLY row: $($r.Out)"
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5))
    $r = Invoke-Kick
    Check ($r.Out -notmatch 'NIGHTLY' -and $r.Code -eq 0) "nightly succeeded today: nothing: $($r.Out)"
    # A nightly that failed an hour ago: a FAILING row, never dispatched.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5)); Set-Runs 'nightly.yml' @((Run 'completed' 'failure' 60), (Run 'completed' 'success' (24 * 60 + 450)))
    $r = Invoke-Kick
    Check (@($r.Dispatched | Where-Object { $_ -match 'nightly' }).Count -eq 0 -and $r.Out -match 'NIGHTLY FAILING') "nightly failed an hour ago: a FAILING row, no dispatch: $($r.Out)"
    # A nightly in flight for 3 h is fine (8 h limit); for 9 h it is STUCK.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5)); Set-Runs 'nightly.yml' @((Run 'in_progress' '' 180))
    $r = Invoke-Kick
    Check ($r.Out -notmatch 'NIGHTLY') "nightly running 3 h: no row: $($r.Out)"
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5)); Set-Runs 'nightly.yml' @((Run 'in_progress' '' 540))
    $r = Invoke-Kick
    Check ($r.Out -match 'NIGHTLY STUCK') "nightly running 9 h: a STUCK row: $($r.Out)"

    # pr-sweep: -NoBoardSync is accepted, and -Json never runs the kick (no row even with a stale board).
    Reset-All; Set-Runs 'board-sync.yml' @()
    $sweep = Join-Path $PSScriptRoot 'pr-sweep.ps1'
    $help = (Get-Command $sweep).Parameters.Keys
    Check ($help -contains 'NoBoardSync') 'pr-sweep has a -NoBoardSync switch'
    # Behaviour, not source text: -Json never runs the kick, so the fake's log stays empty with a stale board.
    $jsonFixture = Join-Path $dir 'sweep.json'
    Set-Content -LiteralPath $jsonFixture -Value '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}' -Encoding utf8
    $env:SCHEDULE_KICK_GH = $fakeGh
    try {
        $sweepOut = @(& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File $sweep -Json $jsonFixture -NoBoard -NoBus -NoDisk -Now '2026-11-30T10:00:00Z')
    }
    finally { Remove-Item Env:\SCHEDULE_KICK_GH -ErrorAction SilentlyContinue }
    Check (($sweepOut -join "`n") -match 'pr-sweep: 0 open') 'the -Json sweep ran to its summary line'
    Check (-not (Test-Path -LiteralPath $log) -or @(Get-Content -LiteralPath $log).Count -eq 0) 'pr-sweep -Json runs no kick: nothing dispatched'
}
finally {
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'schedule-kick tests passed'
exit 0
