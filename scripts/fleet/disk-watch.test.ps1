<#
.SYNOPSIS
Tests disk-watch.ps1 (#1067) with a fake free-space value and fake disk-sweep.ps1 and heavy.ps1: 60 GB
prints nothing; 45 GB a DISK LOW row with the stale GB and no sweep; 25 GB the row and one sweep (a second
run while it's pending starts no other); 5 GB the row, the sweep and DISK CRITICAL. Then pr-sweep.ps1
prints the row from a fixture, and -NoDisk skips it. Nothing real is swept: both scripts are fakes.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

$dir = Join-Path ([IO.Path]::GetTempPath()) "disk-watch-test-$PID"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$log = Join-Path $dir 'heavy.log'
# The fake disk-sweep: a dry run's report; it must never be run with -Apply here except through the fake heavy.
$fakeSweep = Join-Path $dir 'disk-sweep.ps1'
Set-Content -LiteralPath $fakeSweep -Encoding utf8 -Value @'
param([switch] $Apply)
if ($Apply) { 'fake sweep applied'; exit 0 }
'Stale build output (dry run):'
'  cargo hash dirs             12.3 GB  (40 items)'
'  total                       12.3 GB'
'@
# The fake heavy: records its arguments, then stays alive a few seconds, as a sweep waiting for the slot would.
$fakeHeavy = Join-Path $dir 'heavy.ps1'
Set-Content -LiteralPath $fakeHeavy -Encoding utf8 -Value @"
Add-Content -LiteralPath '$log' -Value (`$args -join ' ')
Start-Sleep -Seconds 8
"@
$script = Join-Path $PSScriptRoot 'disk-watch.ps1'
function Invoke-Watch([double] $Free, [string] $State) {
    $env:DISK_WATCH_SWEEP = $fakeSweep
    $env:DISK_WATCH_HEAVY = $fakeHeavy
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -FreeGB $Free -StateFile $State 2>&1 | ForEach-Object { "$_" }) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Get-Starts { if (Test-Path -LiteralPath $log) { @(Get-Content -LiteralPath $log).Count } else { 0 } }
function Wait-Starts([int] $Want) {
    for ($i = 0; $i -lt 50 -and (Get-Starts) -lt $Want; $i++) { Start-Sleep -Milliseconds 200 }
}

try {
    $r = Invoke-Watch 60 (Join-Path $dir 's60.json')
    Check ($r.Code -eq 0 -and -not $r.Out) "60 GB: nothing printed, exit 0 (exit $($r.Code)): $($r.Out)"

    $r = Invoke-Watch 45 (Join-Path $dir 's45.json')
    Check ($r.Code -eq 1 -and $r.Out -match 'DISK LOW: 45\.0 GB free' -and $r.Out -match 'reclaim 12\.3 GB') "45 GB: a DISK LOW row with the stale GB (exit $($r.Code)): $($r.Out)"
    Check ($r.Out -notmatch 'started' -and $r.Out -notmatch 'CRITICAL') "45 GB: no sweep, not critical: $($r.Out)"
    Start-Sleep -Milliseconds 500
    Check ((Get-Starts) -eq 0) "45 GB: heavy.ps1 wasn't run ($(Get-Starts) starts)"

    $state25 = Join-Path $dir 's25.json'
    $r = Invoke-Watch 25 $state25
    Check ($r.Code -eq 1 -and $r.Out -match 'DISK LOW: 25\.0' -and $r.Out -match 'disk-sweep -Apply was started through heavy\.ps1') "25 GB: the row, and the sweep started (exit $($r.Code)): $($r.Out)"
    Check ($r.Out -notmatch 'CRITICAL') "25 GB: not critical"
    Wait-Starts 1
    Check ((Get-Starts) -eq 1) "25 GB: heavy.ps1 started once ($(Get-Starts))"
    Check ((Get-Content -Raw -LiteralPath $log) -match 'disk-sweep\.ps1.*-Apply') "the sweep runs disk-sweep -Apply inside heavy.ps1: $(Get-Content -Raw -LiteralPath $log)"
    $r = Invoke-Watch 25 $state25
    Check ($r.Out -match 'still waiting or running') "25 GB again while the first sweep is pending: no second one: $($r.Out)"
    Start-Sleep -Milliseconds 800
    Check ((Get-Starts) -eq 1) "25 GB again: still one start ($(Get-Starts))"

    # A reused PID: the state names a live process that isn't the sweep (this test's own), so a sweep starts.
    $reused = Join-Path $dir 'reused.json'
    Set-Content -LiteralPath $reused -Encoding utf8 -Value ('{"pid":' + $PID + ',"startTicks":1,"started":"2026-11-29T00:00:00Z"}')
    $before = Get-Starts
    $r = Invoke-Watch 25 $reused
    Check ($r.Out -match 'was started') "a reused PID doesn't count as a pending sweep: $($r.Out)"
    Wait-Starts ($before + 1)

    $r = Invoke-Watch 5 (Join-Path $dir 's5.json')
    Check ($r.Code -eq 1 -and $r.Out -match 'DISK LOW: 5\.0' -and $r.Out -match 'was started' -and $r.Out -match 'DISK CRITICAL: 5\.0 GB free.*dev_notify_human urgent') "5 GB: the row, the sweep and DISK CRITICAL (exit $($r.Code)): $($r.Out)"
    Wait-Starts 3
    Check ((Get-Starts) -eq 3) "5 GB: its own sweep started ($(Get-Starts))"

    # pr-sweep prints the row; -NoDisk skips it.
    $fixture = Join-Path $dir 'prs.json'
    Set-Content -LiteralPath $fixture -Encoding utf8 -Value '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}'
    $env:DISK_WATCH_SWEEP = $fakeSweep
    $env:DISK_WATCH_HEAVY = $fakeHeavy
    $prSweep = Join-Path $PSScriptRoot 'pr-sweep.ps1'
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $prSweep -Json $fixture -NoBoard -NoBus -DiskFreeGB 45 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $code = $LASTEXITCODE
    Check ($out -match 'DISK LOW: 45\.0 GB free' -and $code -eq 1) "pr-sweep prints DISK LOW and flags it (exit $code): $out"
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $prSweep -Json $fixture -NoBoard -NoBus -DiskFreeGB 45 -NoDisk 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($out -notmatch 'DISK LOW') "pr-sweep -NoDisk skips the check: $out"
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $prSweep -Json $fixture -NoBoard -NoBus 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($out -notmatch 'DISK') "pr-sweep -Json without -DiskFreeGB doesn't measure the real disk: $out"
} finally {
    Start-Sleep -Seconds 1
    Remove-Item Env:DISK_WATCH_SWEEP, Env:DISK_WATCH_HEAVY -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
