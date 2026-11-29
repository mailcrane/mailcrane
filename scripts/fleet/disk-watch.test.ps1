<#
.SYNOPSIS
Tests disk-watch.ps1 (#1067) with a fake free-space value and fake disk-sweep.ps1 and heavy.ps1. Nothing
real is swept: both scripts are fakes.

- 60 GB prints nothing (exit 0).
- 45 GB: a DISK LOW row with the stale GB, and no sweep (exit 10).
- The stale figure is kept for an hour: a second run doesn't run the dry run again.
- 25 GB: the row, and one sweep; a second run while it's pending starts no other.
- A reused PID doesn't count as a pending sweep.
- A sweep that didn't run (disk-sweep refused: a java process) is reported on the next run, which starts
  another.
- 5 GB: the row, the sweep and DISK CRITICAL.
- pr-sweep prints and flags the row; -NoDisk skips it; -Json without -DiskFreeGB doesn't measure the disk.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

$dir = Join-Path ([IO.Path]::GetTempPath()) "disk-watch-test-$PID"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$log = Join-Path $dir 'heavy.log'
$dryLog = Join-Path $dir 'dry.log'
$heavyMode = Join-Path $dir 'heavy-mode.txt'
# The fake disk-sweep: a dry run's report (each dry run is logged).
$fakeSweep = Join-Path $dir 'disk-sweep.ps1'
Set-Content -LiteralPath $fakeSweep -Encoding utf8 -Value @"
param([switch] `$Apply)
if (`$Apply) { 'fake sweep applied'; exit 0 }
Add-Content -LiteralPath '$dryLog' -Value 'dry'
'Stale build output (dry run):'
'  cargo hash dirs             12.3 GB  (40 items)'
'  total                       12.3 GB'
"@
# The fake heavy: records its arguments and stays alive a few seconds, as a sweep waiting for the slot
# would. With heavy-mode.txt saying 'refuse' it fails the way disk-sweep does beside a java process.
$fakeHeavy = Join-Path $dir 'heavy.ps1'
Set-Content -LiteralPath $fakeHeavy -Encoding utf8 -Value @"
Add-Content -LiteralPath '$log' -Value (`$args -join ' ')
if ((Test-Path -LiteralPath '$heavyMode') -and (Get-Content -Raw -LiteralPath '$heavyMode').Trim() -eq 'refuse') {
    'disk-sweep: a build may be writing: java (1234). Run again when it has finished.'
    exit 1
}
Start-Sleep -Seconds 6
'fake sweep applied'
exit 0
"@
$script = Join-Path $PSScriptRoot 'disk-watch.ps1'
$stateFiles = New-Object System.Collections.Generic.List[string]
function Invoke-Watch([double] $Free, [string] $State) {
    $stateFiles.Add($State)
    $env:DISK_WATCH_SWEEP = $fakeSweep
    $env:DISK_WATCH_HEAVY = $fakeHeavy
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -FreeGB $Free -StateFile $State 2>&1 | ForEach-Object { "$_" }) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Get-Count([string] $Path) { if (Test-Path -LiteralPath $Path) { @(Get-Content -LiteralPath $Path).Count } else { 0 } }
function Wait-For([scriptblock] $Ready) { for ($i = 0; $i -lt 60 -and -not (& $Ready); $i++) { Start-Sleep -Milliseconds 250 } }
function Read-Json([string] $Path) { try { Get-Content -Raw -LiteralPath $Path -ErrorAction Stop | ConvertFrom-Json } catch { $null } }

try {
    $r = Invoke-Watch 60 (Join-Path $dir 's60.json')
    Check ($r.Code -eq 0 -and -not $r.Out) "60 GB: nothing printed, exit 0 (exit $($r.Code)): $($r.Out)"

    $s45 = Join-Path $dir 's45.json'
    $r = Invoke-Watch 45 $s45
    Check ($r.Code -eq 10 -and $r.Out -match 'DISK LOW: 45\.0 GB free' -and $r.Out -match 'reclaim 12\.3 GB') "45 GB: a DISK LOW row with the stale GB, exit 10 (exit $($r.Code)): $($r.Out)"
    Check ($r.Out -notmatch 'started' -and $r.Out -notmatch 'CRITICAL') "45 GB: no sweep, not critical: $($r.Out)"
    Start-Sleep -Milliseconds 500
    Check ((Get-Count $log) -eq 0) "45 GB: heavy.ps1 wasn't run ($(Get-Count $log) starts)"
    $dryBefore = Get-Count $dryLog
    $r = Invoke-Watch 45 $s45
    Check ((Get-Count $dryLog) -eq $dryBefore -and $r.Out -match 'reclaim 12\.3 GB') "the stale figure is kept for an hour: no second dry run ($(Get-Count $dryLog) dry runs): $($r.Out)"

    $s25 = Join-Path $dir 's25.json'
    $r = Invoke-Watch 25 $s25
    Check ($r.Code -eq 10 -and $r.Out -match 'DISK LOW: 25\.0' -and $r.Out -match 'disk-sweep -Apply was started through heavy\.ps1') "25 GB: the row, and the sweep started (exit $($r.Code)): $($r.Out)"
    Check ($r.Out -notmatch 'CRITICAL') "25 GB: not critical"
    Wait-For { (Get-Count $log) -ge 1 }
    Check ((Get-Count $log) -eq 1) "25 GB: heavy.ps1 started once ($(Get-Count $log))"
    Check ((Get-Content -Raw -LiteralPath $log) -match 'disk-sweep\.ps1.*-Apply') "the sweep runs disk-sweep -Apply inside heavy.ps1: $(Get-Content -Raw -LiteralPath $log)"
    $r = Invoke-Watch 25 $s25
    Check ($r.Out -match 'still waiting or running') "25 GB again while the first sweep is pending: no second one: $($r.Out)"
    Start-Sleep -Milliseconds 800
    Check ((Get-Count $log) -eq 1) "25 GB again: still one start ($(Get-Count $log))"
    Wait-For { $j = Read-Json $s25; $j -and "$($j.lastExit)" -eq '0' }
    $j = Read-Json $s25
    Check ($j -and "$($j.lastExit)" -eq '0' -and $j.lastLine -match 'fake sweep applied') "the finished sweep's result is recorded: exit $($j.lastExit), '$($j.lastLine)'"

    $reused = Join-Path $dir 'reused.json'
    Set-Content -LiteralPath $reused -Encoding utf8 -Value ('{"pid":' + $PID + ',"startTicks":1,"started":"2026-11-29T00:00:00Z"}')
    $before = Get-Count $log
    $r = Invoke-Watch 25 $reused
    Check ($r.Out -match 'was started') "a reused PID doesn't count as a pending sweep: $($r.Out)"
    Wait-For { (Get-Count $log) -gt $before }

    # A sweep that didn't run (disk-sweep refuses beside a java process) is reported, and another starts.
    'refuse' | Set-Content -LiteralPath $heavyMode
    $sRef = Join-Path $dir 'refused.json'
    $r = Invoke-Watch 25 $sRef
    Wait-For { $j = Read-Json $sRef; $j -and "$($j.lastExit)" -eq '1' }
    $r = Invoke-Watch 25 $sRef
    Check ($r.Out -match "the last automatic sweep \(ended .*\) didn't run: disk-sweep: a build may be writing: java" -and $r.Out -match 'was started') "a refused sweep is reported with its reason, and another starts: $($r.Out)"
    Wait-For { $j = Read-Json $sRef; $j -and "$($j.lastExit)" -ne '' }
    Remove-Item -LiteralPath $heavyMode

    $before = Get-Count $log
    $r = Invoke-Watch 5 (Join-Path $dir 's5.json')
    Check ($r.Code -eq 10 -and $r.Out -match 'DISK LOW: 5\.0' -and $r.Out -match 'was started' -and $r.Out -match 'DISK CRITICAL: 5\.0 GB free.*dev_notify_human urgent') "5 GB: the row, the sweep and DISK CRITICAL (exit $($r.Code)): $($r.Out)"
    Wait-For { (Get-Count $log) -gt $before }
    Check ((Get-Count $log) -eq $before + 1) "5 GB: its own sweep started"

    # pr-sweep prints the row; -NoDisk skips it.
    $fixture = Join-Path $dir 'prs.json'
    Set-Content -LiteralPath $fixture -Encoding utf8 -Value '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}'
    $env:DISK_WATCH_SWEEP = $fakeSweep
    $env:DISK_WATCH_HEAVY = $fakeHeavy
    $prSweep = Join-Path $PSScriptRoot 'pr-sweep.ps1'
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $prSweep -Json $fixture -NoBoard -NoBus -DiskFreeGB 45 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $code = $LASTEXITCODE
    Check ($out -match 'DISK LOW: 45\.0 GB free' -and $out -notmatch 'DISK CHECK ERROR' -and $code -eq 1) "pr-sweep prints DISK LOW and flags it (exit $code): $out"
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $prSweep -Json $fixture -NoBoard -NoBus -DiskFreeGB 45 -NoDisk 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($out -notmatch 'DISK LOW') "pr-sweep -NoDisk skips the check: $out"
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $prSweep -Json $fixture -NoBoard -NoBus 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($out -notmatch 'DISK') "pr-sweep -Json without -DiskFreeGB doesn't measure the real disk: $out"
} finally {
    # Stop the detached sweeps this test started (their PIDs are in the state files), then clean up.
    foreach ($f in $stateFiles) {
        $j = Read-Json $f
        if ($j -and $j.pid -and [int]$j.pid -ne $PID) { Stop-Process -Id ([int]$j.pid) -Force -ErrorAction SilentlyContinue }
    }
    Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains($dir) } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 500
    Remove-Item Env:DISK_WATCH_SWEEP, Env:DISK_WATCH_HEAVY -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
