<#
.SYNOPSIS
Tests schedule-kick.ps1 (#1166) with a fake gh: each workflow's run list comes from a JSON file, and each
dispatch is logged instead of run. Nothing reaches GitHub.

- board-sync: success 25 min ago dispatches; 5 min ago doesn't; a run in progress with a success 3 h ago
  doesn't; no runs at all dispatches; a failure 4 min ago doesn't (the 10-minute gap) but 12 min ago does,
  with a FAILING row; a cancelled run is neither a success nor in flight; an unreadable list is a WARNING
  row and no dispatch; a dispatch gh refuses is a WARNING row.
- advisories: success 2 h ago dispatches, 40 min ago doesn't.
- nightly: no success today after 03:00 UTC dispatches; before 03:00 nothing; a success today nothing.
- Every dispatch is `--ref main`; the script always exits 0.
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
    `$text; exit 0
}
if (`$args[0] -eq 'workflow' -and `$args[1] -eq 'run') {
    if (Test-Path -LiteralPath (Join-Path `$dir "refuse-`$(`$args[2])")) { exit 1 }
    Add-Content -LiteralPath '$log' -Value (`$args -join ' ')
    exit 0
}
exit 1
"@

$now = [datetime]::Parse('2026-11-30T10:00:00Z').ToUniversalTime()
function Run([string] $Status, [string] $Conclusion, [double] $MinutesAgo, [double] $Took = 1) {
    $created = $now.AddMinutes(-$MinutesAgo)
    [pscustomobject]@{
        status = $Status; conclusion = $Conclusion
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
    # Success 25 min ago: one dispatch, its row, --ref main.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 26))
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -match 'BOARD-SYNC dispatched \(last success 25 min ago\)') "25 min: one dispatch and its row (got $(Board $r)): $($r.Out)"
    Check ($r.Dispatched -match '--ref main' -and $r.Code -eq 0) "the dispatch is --ref main, exit 0 (got $($r.Code)): $($r.Dispatched)"
    Check ($r.Dispatched.Count -eq 1) "fresh advisories and nightly aren't dispatched (got $($r.Dispatched -join '; '))"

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
    # 12 min ago: past the gap, dispatched.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'failure' 12), (Run 'completed' 'success' 180))
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -match 'last success 179 min ago') "failure 12 min ago: dispatched (got $(Board $r)): $($r.Out)"

    # A cancelled run 15 min ago, the success before it 40 min ago: not in flight, not a success: dispatched.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'cancelled' 15), (Run 'completed' 'success' 41))
    $r = Invoke-Kick
    Check ((Board $r) -eq 1 -and $r.Out -notmatch 'FAILING') "cancelled: dispatched, no FAILING row (got $(Board $r)): $($r.Out)"
    # A cancelled run 3 min ago still holds the dispatch gap.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'cancelled' 3), (Run 'completed' 'success' 41))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0) "cancelled 3 min ago: the gap holds (got $(Board $r)): $($r.Out)"

    # An unreadable list: a WARNING row, nothing dispatched, exit 0; the others still checked.
    Reset-All; Set-Runs 'board-sync.yml' 'FAIL'; Set-Runs 'advisories.yml' @((Run 'completed' 'success' 120))
    $r = Invoke-Kick
    Check ((Board $r) -eq 0 -and $r.Out -match "BOARD-SYNC WARNING: can't read" -and $r.Code -eq 0) "unreadable list: a warning row, exit 0 (got $(Board $r), $($r.Code)): $($r.Out)"
    Check ($r.Out -match 'ADVISORIES dispatched \(last success 119 min ago\)') "advisories still checked after a warning: $($r.Out)"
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

    # The nightly: yesterday's success only, at 10:00: dispatched; at 02:50: too early; today's success: nothing.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5)); Set-Runs 'nightly.yml' @((Run 'completed' 'success' (24 * 60 + 450)))
    $r = Invoke-Kick
    Check (@($r.Dispatched | Where-Object { $_ -match 'nightly\.yml --repo \S+ --ref main' }).Count -eq 1 -and $r.Out -match 'NIGHTLY dispatched \(no success today; last success 2026-11-29 02:30Z\)') "nightly missing today: dispatched: $($r.Out) / $($r.Dispatched -join '; ')"
    $early = $now.Date.AddHours(2).AddMinutes(50)
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    $r = Invoke-Kick -At $early
    Check (@($r.Dispatched | Where-Object { $_ -match 'nightly' }).Count -eq 0) "before 03:00 UTC: nightly not dispatched: $($r.Dispatched -join '; ')"
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5))
    $r = Invoke-Kick
    Check (@($r.Dispatched | Where-Object { $_ -match 'nightly' }).Count -eq 0) "nightly succeeded today: nothing: $($r.Dispatched -join '; ')"
    # A nightly dispatched (and failed) an hour ago isn't dispatched again: the 6 h gap.
    Reset-All; Set-Runs 'board-sync.yml' @((Run 'completed' 'success' 5)); Set-Runs 'nightly.yml' @((Run 'completed' 'failure' 60), (Run 'completed' 'success' (24 * 60 + 450)))
    $r = Invoke-Kick
    Check (@($r.Dispatched | Where-Object { $_ -match 'nightly' }).Count -eq 0 -and $r.Out -match 'NIGHTLY FAILING') "nightly failed an hour ago: not again, a FAILING row: $($r.Out)"

    # pr-sweep: -NoBoardSync is accepted, and -Json never runs the kick (no row even with a stale board).
    Reset-All; Set-Runs 'board-sync.yml' @()
    $sweep = Join-Path $PSScriptRoot 'pr-sweep.ps1'
    $help = (Get-Command $sweep).Parameters.Keys
    Check ($help -contains 'NoBoardSync') 'pr-sweep has a -NoBoardSync switch'
    $sweepText = Get-Content -Raw -LiteralPath $sweep
    Check ($sweepText -match "-not \`$NoBoardSync -and -not \`$Json -and -not \`$Report -and \`$Out -eq 'table' -and -not \`$env:GITHUB_ACTIONS") 'pr-sweep runs the kick only on a table sweep outside CI'
}
finally {
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'schedule-kick tests passed'
exit 0
