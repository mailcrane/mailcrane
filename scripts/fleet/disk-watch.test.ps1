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
- The sweep log (#1952): one row per sweep with every column, a reason with a comma and a quote that
  round-trips through Import-Csv, a `lost` row for a sweep whose process ended without a result, the
  rename past 5 MB, and a locked file that only warns.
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
param([switch] `$Apply, [switch] `$SkipAgentWorktrees)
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
if ((Test-Path -LiteralPath '$heavyMode') -and (Get-Content -Raw -LiteralPath '$heavyMode').Trim() -eq 'utf8') {
    [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding `$false
    'disk-sweep: started 2026-12-11T10:00:00Z'
    'disk-sweep: free before 12.5 GB'
    "kept: branch-`$([char]0xE9)"
    exit 0
}
if ((Test-Path -LiteralPath '$heavyMode') -and (Get-Content -Raw -LiteralPath '$heavyMode').Trim() -eq 'report') {
    'disk-sweep: Deleted (keeping the 8 newest of each, and anything under 24 h):'
    '  cargo build/                4.5 GB  (12 items)'
    '  total                       4.5 GB'
    'done, "really" now'
    ''
    'Not touched (report only):'
    '  free on C:                41.2 GB'
    exit 0
}
Start-Sleep -Seconds 6
'fake sweep applied'
exit 0
"@
$script = Join-Path $PSScriptRoot 'disk-watch.ps1'
$stateFiles = New-Object System.Collections.Generic.List[string]
function Invoke-Watch([double] $Free, [string] $State, [string[]] $More = @()) {
    $stateFiles.Add($State)
    $env:DISK_WATCH_SWEEP = $fakeSweep
    $env:DISK_WATCH_HEAVY = $fakeHeavy
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -FreeGB $Free -StateFile $State -CsvFile "$State.csv" @More 2>&1 | ForEach-Object { "$_" }) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Get-Count([string] $Path) { if (Test-Path -LiteralPath $Path) { @(Get-Content -LiteralPath $Path).Count } else { 0 } }
# Waits for $Ready until a deadline (60 s: a loaded CI shard ran the fake sweep past the old 15 s, #2214), and stops as
# soon as it holds. On a timeout it says how long it waited, for what, and what $Held showed, so a real failure is clear.
function Wait-For([scriptblock] $Ready, [string] $What = 'the condition', [scriptblock] $Held = $null, [int] $Seconds = 60) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ($true) {
        if (& $Ready) { return $true }
        if ((Get-Date) -ge $until) { break }
        Start-Sleep -Milliseconds 250
    }
    $heldText = if ($Held) { try { "$(& $Held)" } catch { "(unreadable: $($_.Exception.Message))" } } else { '' }
    Write-Host "timed out after $Seconds s waiting for $What$(if ($heldText) { "; it held: $heldText" })"
    return $false
}
function Read-Raw([string] $Path) { try { Get-Content -Raw -LiteralPath $Path -ErrorAction Stop } catch { "(no file: $Path)" } }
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
    Wait-For { (Get-Count $log) -ge 1 } 'the sweep to start' { "$(Get-Count $log) starts" } | Out-Null
    Check ((Get-Count $log) -eq 1) "25 GB: heavy.ps1 started once ($(Get-Count $log))"
    Check ((Get-Content -Raw -LiteralPath $log) -match 'disk-sweep\.ps1.*-Apply') "the sweep runs disk-sweep -Apply inside heavy.ps1: $(Get-Content -Raw -LiteralPath $log)"
    $r = Invoke-Watch 25 $s25
    Check ($r.Out -match 'still waiting or running') "25 GB again while the first sweep is pending: no second one: $($r.Out)"
    Start-Sleep -Milliseconds 800
    Check ((Get-Count $log) -eq 1) "25 GB again: still one start ($(Get-Count $log))"
    Wait-For { $j = Read-Json $s25; $j -and "$($j.lastExit)" -eq '0' } 'the finished sweep to be recorded' { Read-Raw $s25 } | Out-Null
    $j = Read-Json $s25
    Check ($j -and "$($j.lastExit)" -eq '0' -and $j.lastLine -match 'fake sweep applied') "the finished sweep's result is recorded: exit $($j.lastExit), '$($j.lastLine)'"
    Wait-For { Test-Path -LiteralPath "$s25.csv" } 'the sweep log' { Read-Raw $s25 } | Out-Null
    $rows = @(Import-Csv -LiteralPath "$s25.csv")
    Check ($rows.Count -eq 1 -and $rows[0].trigger -eq 'auto' -and $rows[0].exit -eq '0' -and $rows[0].freeBeforeGB -eq '25.0' -and $rows[0].reclaimedGB -eq '' -and $rows[0].reason -eq 'fake sweep applied') "the started sweep logs one auto row: $(($rows | ConvertTo-Json -Compress))"

    # The sweep log (#1952): a sweep run by hand gives one row with every column.
    'report' | Set-Content -LiteralPath $heavyMode
    $sLog = Join-Path $dir 'log.json'
    $r = Invoke-Watch 20 $sLog @('-RunSweep')
    Check ($r.Code -eq 0) "-RunSweep exits 0 (exit $($r.Code)): $($r.Out)"
    $rows = @(Import-Csv -LiteralPath "$sLog.csv")
    $cols = if ($rows.Count) { @($rows[0].PSObject.Properties.Name) -join ',' } else { '' }
    Check ($cols -eq 'started,ended,trigger,freeBeforeGB,freeAfterGB,exit,reclaimedGB,reason') "the log's columns: $cols"
    Check ($rows.Count -eq 1 -and $rows[0].trigger -eq 'manual' -and $rows[0].exit -eq '0' -and $rows[0].freeBeforeGB -eq '20.0' -and $rows[0].freeAfterGB -eq '20.0' -and $rows[0].reclaimedGB -eq '4.5') "one manual row with the free space and the reclaimed GB: $(($rows | ConvertTo-Json -Compress))"
    Check ($rows.Count -eq 1 -and $rows[0].started -match '^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$' -and $rows[0].ended -match '^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$') "started and ended are ISO UTC: $($rows[0].started) $($rows[0].ended)"
    Check ($rows.Count -eq 1 -and $rows[0].reason -ceq 'done, "really" now') "a reason with a comma and a quote (the last line before the report-only block) round-trips: [$($rows[0].reason)]"

    # Locked by another process: a warning, the same exit, and the state is still recorded.
    $lock = [IO.File]::Open("$sLog.csv", 'Open', 'ReadWrite', 'None')
    try { $r = Invoke-Watch 20 $sLog @('-RunSweep') } finally { $lock.Dispose() }
    Check ($r.Code -eq 0 -and $r.Out -match "couldn't add this sweep's row") "a locked log warns and exits 0 (exit $($r.Code)): $($r.Out)"
    Check (@(Import-Csv -LiteralPath "$sLog.csv").Count -eq 1) 'a locked log is left as it was'
    $j = Read-Json $sLog
    Check ($j -and "$($j.lastExit)" -eq '0') "a locked log doesn't stop the state being recorded: $($j.lastExit)"

    # Past 5 MB the log is renamed to .1.csv, replacing the old one.
    $big = Join-Path $dir 'big.json'
    Set-Content -LiteralPath "$big.1.csv" -Value 'old' -Encoding ascii
    $fs = [IO.File]::Create("$big.csv"); $fs.SetLength(5MB + 1); $fs.Dispose()
    $r = Invoke-Watch 20 $big @('-RunSweep')
    Check ((Get-Item -LiteralPath "$big.1.csv").Length -eq 5MB + 1 -and @(Import-Csv -LiteralPath "$big.csv").Count -eq 1) "past 5 MB the log becomes .1.csv and a new one starts: $($r.Out)"
    Remove-Item -LiteralPath $heavyMode

    # A sweep whose process ended without a result gets one 'lost' row, and the next run reports it.
    $sLost = Join-Path $dir 'lost.json'
    $dead = Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile', '-Command', 'exit 0' -WindowStyle Hidden -PassThru
    $dead.WaitForExit()
    Set-Content -LiteralPath $sLost -Encoding utf8 -Value ('{"pid":' + $dead.Id + ',"startTicks":1,"started":"2026-11-29T00:00:00Z","freeBeforeGB":"21.0","lastExit":""}')
    $r = Invoke-Watch 45 $sLost
    $rows = @(Import-Csv -LiteralPath "$sLost.csv")
    Check ($rows.Count -eq 1 -and $rows[0].exit -eq 'lost' -and $rows[0].reason -eq 'the sweep process ended without a result' -and $rows[0].started -eq '2026-11-29T00:00:00Z' -and $rows[0].trigger -eq 'auto' -and $rows[0].freeBeforeGB -eq '21.0' -and $rows[0].freeAfterGB -eq '45.0') "a lost sweep gets a 'lost' row: $(($rows | ConvertTo-Json -Compress))"
    $r = Invoke-Watch 45 $sLost
    Check (@(Import-Csv -LiteralPath "$sLost.csv").Count -eq 1) 'a lost sweep is logged once'

    # (#1968) The sweep saves its result between the lost check's first read and its write: no 'lost' row.
    $sRace = Join-Path $dir 'race.json'
    Set-Content -LiteralPath $sRace -Encoding utf8 -Value ('{"pid":' + $dead.Id + ',"startTicks":1,"started":"2026-11-29T00:00:00Z","freeBeforeGB":"21.0","lastExit":""}')
    $hook = Join-Path $dir 'race-hook.ps1'
    Set-Content -LiteralPath $hook -Encoding utf8 -Value ('Set-Content -LiteralPath ''' + $sRace + ''' -Encoding utf8 -Value ''{"pid":' + $dead.Id + ',"startTicks":1,"started":"2026-11-29T00:00:00Z","lastExit":0}''')
    $env:DISK_WATCH_TEST_AFTER_FIRST_READ = $hook
    try { $r = Invoke-Watch 45 $sRace } finally { Remove-Item Env:DISK_WATCH_TEST_AFTER_FIRST_READ -ErrorAction SilentlyContinue }
    $j = Read-Json $sRace
    Check (-not (Test-Path -LiteralPath "$sRace.csv") -and "$($j.lastExit)" -eq '0') "no false 'lost' row when the result lands between the reads; lastExit stays 0 (got '$($j.lastExit)'): $($r.Out)"

    # (#1968 review) A different run took over the state (another pid, still running): no 'lost' row, its state kept.
    $sOther = Join-Path $dir 'other.json'
    Set-Content -LiteralPath $sOther -Encoding utf8 -Value ('{"pid":' + $dead.Id + ',"startTicks":1,"started":"2026-11-29T00:00:00Z","freeBeforeGB":"21.0","lastExit":""}')
    $hook2 = Join-Path $dir 'other-hook.ps1'
    Set-Content -LiteralPath $hook2 -Encoding utf8 -Value ('Set-Content -LiteralPath ''' + $sOther + ''' -Encoding utf8 -Value ''{"pid":' + $PID + ',"started":"2026-12-13T00:00:00Z"}''')
    $env:DISK_WATCH_TEST_AFTER_FIRST_READ = $hook2
    try { $r = Invoke-Watch 45 $sOther } finally { Remove-Item Env:DISK_WATCH_TEST_AFTER_FIRST_READ -ErrorAction SilentlyContinue }
    $j = Read-Json $sOther
    Check (-not (Test-Path -LiteralPath "$sOther.csv") -and "$($j.pid)" -eq "$PID" -and "$($j.lastExit)" -eq '') "a state taken over by another pid gets no 'lost' row and is left as it is (got pid '$($j.pid)', lastExit '$($j.lastExit)'): $($r.Out)"

    # (#1968) The sweep's own start and free space, and UTF-8 output, reach the row.
    'utf8' | Set-Content -LiteralPath $heavyMode
    $sUtf = Join-Path $dir 'utf8.json'
    $r = Invoke-Watch 20 $sUtf @('-RunSweep')
    $rows = @(Import-Csv -LiteralPath "$sUtf.csv" -Encoding UTF8)
    Check ($rows.Count -eq 1 -and $rows[0].started -eq '2026-12-11T10:00:00Z' -and $rows[0].freeBeforeGB -eq '12.5') "the sweep's own started and free-before reach the row: $(($rows | ConvertTo-Json -Compress))"
    Check ($rows.Count -eq 1 -and $rows[0].reason -ceq "kept: branch-$([char]0xE9)") "a non-ASCII reason is read as UTF-8: [$($rows[0].reason)]"
    Remove-Item -LiteralPath $heavyMode

    $reused = Join-Path $dir 'reused.json'
    Set-Content -LiteralPath $reused -Encoding utf8 -Value ('{"pid":' + $PID + ',"startTicks":1,"started":"2026-11-29T00:00:00Z"}')
    $before = Get-Count $log
    $r = Invoke-Watch 25 $reused
    Check ($r.Out -match 'was started') "a reused PID doesn't count as a pending sweep: $($r.Out)"
    Wait-For { (Get-Count $log) -gt $before } 'another sweep start' { "$(Get-Count $log) starts, $before before" } | Out-Null

    # A sweep that didn't run (disk-sweep refuses beside a java process) is reported, and another starts.
    'refuse' | Set-Content -LiteralPath $heavyMode
    $sRef = Join-Path $dir 'refused.json'
    $r = Invoke-Watch 25 $sRef
    Wait-For { $j = Read-Json $sRef; $j -and "$($j.lastExit)" -eq '1' } 'the refused sweep to be recorded' { Read-Raw $sRef } | Out-Null
    $r = Invoke-Watch 25 $sRef
    Check ($r.Out -match "the last automatic sweep \(ended .*\) didn't run: disk-sweep: a build may be writing: java" -and $r.Out -match 'was started') "a refused sweep is reported with its reason, and another starts: $($r.Out)"
    Wait-For { $j = Read-Json $sRef; $j -and "$($j.lastExit)" -ne '' } 'the sweep result to be recorded' { Read-Raw $sRef } | Out-Null
    Remove-Item -LiteralPath $heavyMode

    $before = Get-Count $log
    $r = Invoke-Watch 5 (Join-Path $dir 's5.json')
    Check ($r.Code -eq 10 -and $r.Out -match 'DISK LOW: 5\.0' -and $r.Out -match 'was started' -and $r.Out -match 'DISK CRITICAL: 5\.0 GB free.*dev_notify_human urgent') "5 GB: the row, the sweep and DISK CRITICAL (exit $($r.Code)): $($r.Out)"
    Wait-For { (Get-Count $log) -gt $before } 'another sweep start' { "$(Get-Count $log) starts, $before before" } | Out-Null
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
