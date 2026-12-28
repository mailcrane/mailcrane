<#
.SYNOPSIS
Tests the heavy-job log (#737): heavy.ps1 appends one row to the log when a run ends, whatever the way it ends.

.DESCRIPTION
Private mutex, lock file and log, short sleeps, never a real build. Each outcome (ok, failed, timed-out-waiting,
memory-gate, refused, cancelled, and killed, stopped and released for a run stopped from outside) gives exactly
one row; a run whose -Cancel failed still logs itself; the row holds a class and no command line; the peak and
free memory come from the sampler (its readings set by files), the peak from the run's own process tree only; the
file rotates at its limit. Exits 1 on the first failure.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
. (Join-Path $here 'heavy-test-free.ps1')
$heavy = Join-Path $here 'heavy.ps1'
. (Join-Path $here 'heavy-log.ps1')
. (Join-Path $here 'heavy-jobs.ps1')
$failed = $false
$tmp = [IO.Path]::GetTempPath()
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-log-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $tmp "heavy-log-test-$PID.lock"
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $tmp "heavy-log-test-refusals-$PID.csv"
$logFile = Join-Path $tmp "heavy-log-test-$PID.csv"
$rotated = Join-Path $tmp "heavy-log-test-$PID.1.csv"
$env:MAILCRANE_HEAVY_LOG_FILE = $logFile
$plenty = Join-Path $tmp "heavy-log-test-plenty-$PID.txt"
$javaFile = Join-Path $tmp "heavy-log-test-java-$PID.txt"
Set-FreeMB $plenty 65536
'1234.5' | Set-Content $javaFile
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $plenty
$env:MAILCRANE_HEAVY_JAVA_MB_FILE = $javaFile
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_POLL_SECONDS = '1'
$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS = '1'
$env:MAILCRANE_HEAVY_SAMPLE_SECONDS = '0.2'
$env:DEV_SYNC_SEAT = 'log-seat'
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}
function Get-Rows {
    if (-not (Test-Path $logFile)) { return @() }
    return @(Get-Content $logFile | Select-Object -Skip 1 | Where-Object { $_ } | ForEach-Object {
        $f = $_ -split ','
        [pscustomobject]@{ started = $f[0]; seat = $f[1]; cls = $f[2]; wait = $f[3]; run = $f[4]; exit = $f[5]; peak = $f[6]; free0 = $f[7]; freeMin = $f[8]; outcome = $f[9]; n = $f.Count }
    })
}
function Reset-Log { Remove-Item -Force $logFile, $rotated -ErrorAction SilentlyContinue }
function Invoke-Heavy([string[]] $Wrapped) {
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy @Wrapped) -join "`n"
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Start-Heavy([string[]] $Wrapped) {
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy) + $Wrapped)
    $null = $p.Handle
    return $p
}
function Wait-Rows([int] $Count) {
    $until = (Get-Date).AddSeconds(30)
    while (@(Get-Rows).Count -lt $Count -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    return @(Get-Rows)
}
# The record of the run that holds the slot now: the newest one not ended.
function Get-LiveRecord {
    return @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { $null -eq $_.endedTicks } | Sort-Object { [long]$_.sinceTicks } -Descending) | Select-Object -First 1
}
# Waits for the live record: the lock file shows before the run's job record is written, and a loaded
# runner takes longer than a fixed sleep (#2151). Returns it, or $null after the budget.
function Wait-LiveRecord([int] $Seconds = 60) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        $r = Get-LiveRecord
        if ($r) { return $r }
        Start-Sleep -Milliseconds 200
    }
    return Get-LiveRecord
}
# Waits until the live record says the run holds a slot (heldTicks set): its last rewrite before it runs.
function Wait-Held([int] $Seconds = 60) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        $r = Get-LiveRecord
        if ($r -and $r.heldTicks) { return $r }
        Start-Sleep -Milliseconds 100
    }
    return Get-LiveRecord
}
function Wait-Holder {
    $until = (Get-Date).AddSeconds(30)
    while (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
}

# 1. The class of a command, never its command line.
$cases = @(
    @{ w = @('cargo', 'test', '-p', 'core'); c = 'cargo-test' }
    @{ w = @('cargo', '+nightly', 'clippy', '--all'); c = 'cargo-clippy' }
    @{ w = @('cargo', 'check', '-p', 'core'); c = 'cargo-build' }
    @{ w = @('cargo.exe', 'xtask', 'ci', '--strict'); c = 'cargo-xtask' }
    @{ w = @('./gradlew', ':app:testDebugUnitTest'); c = 'gradle-test' }
    @{ w = @('./gradlew', ':app:assembleDebug'); c = 'gradle-assemble' }
    @{ w = @('./gradlew', ':app:lintDebug'); c = 'gradle-lint' }
    @{ w = @('./gradlew', ':app:verifyRoborazziDebug'); c = 'gradle-roborazzi' }
    @{ w = @('./gradlew', ':app:connectedDebugAndroidTest'); c = 'gradle-connected' }
    @{ w = @('./gradlew', ':app:assembleDebugAndroidTest'); c = 'gradle-assemble' }
    @{ w = @('powershell', '-Command', 'exit 0'); c = 'other' }
)
foreach ($case in $cases) {
    $got = Get-HeavyCommandClass $case.w
    Check ($got -eq $case.c) "$($case.w -join ' ') is $($case.c) (got $got)"
}

# 2. A run that succeeds: one row, a header, the class, the exit, the readings the sampler took.
Reset-Log
$r = Invoke-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 1; Write-Output SECRET-ARG-737; exit 0')
$rows = @(Get-Rows)
$header = if (Test-Path $logFile) { (Get-Content $logFile -TotalCount 1) } else { '' }
Check ($r.Code -eq 0 -and $rows.Count -eq 1) "a successful run writes one row (exit $($r.Code), $($rows.Count) rows)" $r.Out
Check ($header -eq 'started_utc,seat,command_class,queue_wait_s,run_s,exit,peak_java_mb,free_mb_start,free_mb_min,outcome') "the file starts with the header ($header)"
if ($rows.Count -eq 1) {
    $row = $rows[0]
    Check ($row.outcome -eq 'ok' -and $row.exit -eq '0' -and $row.seat -eq 'log-seat' -and $row.cls -eq 'other' -and $row.n -eq 10) "the row says ok, exit 0, the seat and a class ($($rows[0] | ConvertTo-Json -Compress))"
    Check ($row.started -match '^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$') "the time is ISO 8601 UTC ($($row.started))"
    Check ([double]::Parse($row.run, [Globalization.CultureInfo]::InvariantCulture) -ge 1) "run_s covers the command ($($row.run))"
    Check ($row.peak -eq '1234.5') "peak_java_mb is the highest sample ($($row.peak))"
    Check ($row.free0 -eq '65536' -and $row.freeMin -eq '65536') "free_mb_start and free_mb_min come from the samples ($($row.free0), $($row.freeMin))"
    Check ($row.wait -match '^\d+(\.\d)?$' -and $row.run -match '^\d+(\.\d)?$') "numbers use a dot as decimal separator ($($row.wait), $($row.run))"
}
Check (-not ((Get-Content -Raw $logFile) -match 'SECRET-ARG-737|Start-Sleep|-Command')) 'the log holds no command line or argument'

# 3. A run that fails.
$r = Invoke-Heavy @('powershell.exe', '-NoProfile', '-Command', 'exit 7')
$rows = @(Get-Rows)
Check ($r.Code -eq 7 -and $rows.Count -eq 2 -and $rows[1].outcome -eq 'failed' -and $rows[1].exit -eq '7') "a failing run adds a row: failed, exit 7 (exit $($r.Code), $($rows.Count) rows)"

# 4. A run refused for memory at once.
Set-FreeMB $plenty 100
$r = Invoke-Heavy @('powershell.exe', '-NoProfile', '-Command', 'exit 0')
Set-FreeMB $plenty 65536
$rows = @(Get-Rows)
Check ($r.Code -eq 3 -and $rows.Count -eq 3 -and $rows[2].outcome -eq 'memory-gate' -and $rows[2].run -eq '0') "a refusal for memory adds a memory-gate row (exit $($r.Code), $($rows.Count) rows)" $r.Out

# 5. A disk refusal.
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '2'
$r = Invoke-Heavy @('powershell.exe', '-NoProfile', '-Command', 'exit 0')
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$rows = @(Get-Rows)
Check ($r.Code -eq 3 -and $rows.Count -eq 4 -and $rows[3].outcome -eq 'refused') "a refusal for disk adds a refused row (exit $($r.Code), $($rows.Count) rows)" $r.Out

# 6. A waiter that gives up writes its own row, and the holder's cancel writes one for the run it stops.
$holder = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60')
Wait-Holder
# Until the holder has its slot in its record, not for a fixed second (#2848): the lock file shows before the
# run rewrites its record once more, and -Cancel killing it in that write left an empty record and no row.
$null = Wait-Held
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '2'
$r = Invoke-Heavy @('powershell.exe', '-NoProfile', '-Command', 'exit 0')
Remove-Item Env:\MAILCRANE_HEAVY_MAX_WAIT_SECONDS
$rows = @(Get-Rows)
Check ($r.Code -eq 3 -and $rows.Count -eq 5 -and $rows[4].outcome -eq 'timed-out-waiting' -and $rows[4].run -eq '0' -and [double]::Parse($rows[4].wait, [Globalization.CultureInfo]::InvariantCulture) -ge 2) "a waiter that times out writes a timed-out-waiting row with its wait (exit $($r.Code), $($rows.Count) rows)" $r.Out
$cancel = Invoke-Heavy @('-Cancel')
$rows = @(Get-Rows)
Check ($rows.Count -eq 6 -and $rows[5].outcome -eq 'cancelled' -and $rows[5].seat -eq 'log-seat') "-Cancel writes a cancelled row for the run it stops ($($rows.Count) rows, cancel exit $($cancel.Code))" $cancel.Out
if ($rows.Count -eq 6) { Check ([double]::Parse($rows[5].run, [Globalization.CultureInfo]::InvariantCulture) -ge 1) "the cancelled row's run_s counts from taking the slot ($($rows[5].run))" }
if (-not $holder.HasExited) { Stop-Process -Id $holder.Id -Force -ErrorAction SilentlyContinue }

# 6b. A run whose row a stopper wrote already doesn't log itself again, if it reaches its end anyway.
Reset-Log
$ghost = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 15')
Wait-Holder
Start-Sleep -Seconds 1
$rec = Wait-LiveRecord
if ($rec) {
    Complete-HeavyJobRecord $env:MAILCRANE_HEAVY_LOCK_FILE ([int]$rec.pid) ([long]$rec.pidStart) 'cancelled'
    Add-HeavyLogRowForRecord $rec.Path @('cancelled') $env:MAILCRANE_HEAVY_MUTEX
}
$ghost.WaitForExit(60000) | Out-Null
$rows = @(Get-Rows)
Check ($rec -and $rows.Count -eq 1 -and $rows[0].outcome -eq 'cancelled') "a run whose row is written already writes none of its own ($($rows.Count) rows)"

# 6c. A run that -Cancel marked cancelled but failed to stop (its record says cancelled, no row written) still
# logs its own end (#737 review): without the fix, it wrote no row at all.
Reset-Log
$ghost = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 15')
Wait-Holder
Start-Sleep -Seconds 1
$rec = Wait-LiveRecord
if ($rec) { Complete-HeavyJobRecord $env:MAILCRANE_HEAVY_LOCK_FILE ([int]$rec.pid) ([long]$rec.pidStart) 'cancelled' }
$ghost.WaitForExit(60000) | Out-Null
$rows = @(Get-Rows)
Check ($rec -and $rows.Count -eq 1 -and $rows[0].outcome -eq 'ok' -and $rows[0].peak -eq '1234.5') "a run -Cancel failed to stop logs its own end, with its samples ($($rows.Count) rows: $($rows | ConvertTo-Json -Compress))"
# And -Cancel takes its mark back when the stop fails, so the record reads as running again (a made-up record:
# a real one's watchdog would see it).
$fakePath = Get-HeavyJobRecordPath $env:MAILCRANE_HEAVY_LOCK_FILE 2147480000
Set-Content -Encoding utf8 -LiteralPath $fakePath -Value (([pscustomobject]@{ pid = 2147480000; pidStart = 42; endedTicks = 1; exit = 'cancelled' }) | ConvertTo-Json -Compress)
Undo-HeavyJobRecordEnd $env:MAILCRANE_HEAVY_LOCK_FILE 2147480000 42 'cancelled'
$back = Get-Content -Raw $fakePath | ConvertFrom-Json
Remove-Item -Force -LiteralPath $fakePath -ErrorAction SilentlyContinue
Check ($null -eq $back.endedTicks -and $null -eq $back.exit) "a failed stop's mark is taken back ($($back | ConvertTo-Json -Compress))"

# 6d. A run killed from outside: its watchdog writes a killed row (#737 review).
Reset-Log
$victim = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60')
Wait-Holder
Start-Sleep -Seconds 1
$rec = Wait-LiveRecord
if ($rec) { Stop-Process -Id ([int]$rec.pid) -Force -ErrorAction SilentlyContinue }
$rows = Wait-Rows 1
$victim.WaitForExit(60000) | Out-Null
Start-Sleep -Seconds 2
$rows = @(Get-Rows)
Check ($rec -and $rows.Count -eq 1 -and $rows[0].outcome -eq 'killed' -and $rows[0].seat -eq 'log-seat' -and $rows[0].cls -eq 'other') "a killed run gets one killed row from its watchdog ($($rows.Count) rows: $($rows | ConvertTo-Json -Compress))"

# 6e. A run whose caller went away: its watchdog stops it and writes a stopped row.
Reset-Log
$victim = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60')
Wait-Holder
Start-Sleep -Seconds 1
$rec = Wait-LiveRecord
# The copy of heavy.ps1 started here relaunched the run: it is the run's parent.
Stop-Process -Id $victim.Id -Force -ErrorAction SilentlyContinue
$rows = Wait-Rows 1
Start-Sleep -Seconds 2
$rows = @(Get-Rows)
Check ($rec -and $rows.Count -eq 1 -and $rows[0].outcome -eq 'stopped' -and [double]::Parse($rows[0].run, [Globalization.CultureInfo]::InvariantCulture) -ge 1) "a run whose caller is gone gets one stopped row ($($rows.Count) rows: $($rows | ConvertTo-Json -Compress))"

# 6f. -Release of a stale holder writes a released row, and only that one.
Reset-Log
$victim = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60')
Wait-Holder
Start-Sleep -Seconds 2
$env:MAILCRANE_HEAVY_MAX_HOLD_MINUTES = '0'
$env:DEV_SYNC_SEAT = 'mailbot.lead'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Release) -join "`n"
$env:DEV_SYNC_SEAT = 'log-seat'
Remove-Item Env:\MAILCRANE_HEAVY_MAX_HOLD_MINUTES
$victim.WaitForExit(60000) | Out-Null
$null = Wait-Rows 1
Start-Sleep -Seconds 3
$rows = @(Get-Rows)
Check ($rows.Count -eq 1 -and $rows[0].outcome -eq 'released' -and $rows[0].seat -eq 'log-seat') "-Release writes one released row for the holder it stops ($($rows.Count) rows: $($rows | ConvertTo-Json -Compress))" $out

# 6g. The peak counts Java in the run's own tree, a daemon whose client has exited included, never another's,
# nor a process that got a pid the tree used before.
$t0 = [DateTime]::UtcNow.AddMinutes(-10)
$mine = @{ 100 = [long]0 }
$procs = @(
    [pscustomobject]@{ Name = 'java.exe'; ProcessId = 101; ParentProcessId = 100; WorkingSetSize = 100MB; CreationDate = $t0.AddSeconds(1) }
    [pscustomobject]@{ Name = 'java.exe'; ProcessId = 102; ParentProcessId = 101; WorkingSetSize = 500MB; CreationDate = $t0.AddSeconds(2) }
    [pscustomobject]@{ Name = 'java.exe'; ProcessId = 200; ParentProcessId = 1; WorkingSetSize = 2000MB; CreationDate = $t0 }
    [pscustomobject]@{ Name = 'cargo.exe'; ProcessId = 103; ParentProcessId = 100; WorkingSetSize = 900MB; CreationDate = $t0.AddSeconds(1) }
)
$first = Get-HeavyTreeJavaMB $procs $mine 100
$second = Get-HeavyTreeJavaMB @($procs | Where-Object { $_.ProcessId -ne 101 }) $mine 100
# 103 has ended and its pid went to another seat's java; 101's pid is gone and an older process's child keeps it.
$reused = @(
    [pscustomobject]@{ Name = 'java.exe'; ProcessId = 102; ParentProcessId = 101; WorkingSetSize = 500MB; CreationDate = $t0.AddSeconds(2) }
    [pscustomobject]@{ Name = 'java.exe'; ProcessId = 103; ParentProcessId = 1; WorkingSetSize = 3000MB; CreationDate = $t0.AddSeconds(30) }
    [pscustomobject]@{ Name = 'java.exe'; ProcessId = 300; ParentProcessId = 102; WorkingSetSize = 700MB; CreationDate = $t0 }
)
$third = Get-HeavyTreeJavaMB $reused $mine 100
Check ($first -eq 600 -and $second -eq 500 -and $third -eq 500) "the peak is the run's own Java only, its daemon kept after the client exits, no reused pid ($first, $second, $third)"

# 6h. A stopper's row takes the class the run recorded (not one split from its cut command line), and none is
# written for a run whose marker says it has its row; a marker from an earlier run with that pid doesn't count.
Reset-Log
$fakePath = Get-HeavyJobRecordPath $env:MAILCRANE_HEAVY_LOCK_FILE 2147480001
$since = [DateTime]::UtcNow.AddSeconds(-30).Ticks
Set-Content -Encoding utf8 -LiteralPath $fakePath -Value (([pscustomobject]@{ pid = 2147480001; pidStart = 77; seat = 'log-seat'; command = 'C:\Program Files\Rust\cargo.exe test'; class = 'cargo-test'; sinceTicks = $since; heldTicks = $since; endedTicks = [DateTime]::UtcNow.Ticks; exit = 'killed' }) | ConvertTo-Json -Compress)
Set-Content -LiteralPath "$fakePath.logged" -Value '76'
Add-HeavyLogRowForRecord $fakePath @('killed') $env:MAILCRANE_HEAVY_MUTEX
Add-HeavyLogRowForRecord $fakePath @('killed') $env:MAILCRANE_HEAVY_MUTEX
$rows = @(Get-Rows)
$marker = (Get-Content -Raw -LiteralPath "$fakePath.logged").Trim()
Remove-Item -Force -LiteralPath $fakePath, "$fakePath.logged" -ErrorAction SilentlyContinue
Check ($rows.Count -eq 1 -and $rows[0].cls -eq 'cargo-test' -and $rows[0].outcome -eq 'killed' -and $marker -eq '77') "a stopper's row uses the recorded class, once per run ($($rows.Count) rows, marker ${marker}: $($rows | ConvertTo-Json -Compress))"


# A job record is written whole or not at all (#2848): a run killed while it rewrites its record (-Cancel does that
# to a holder that has just taken its slot) used to leave it empty, and the run got no log row, so a count of rows
# came up one short. A child rewrites a record in a loop and is killed at random moments: the record always reads.
$recFile = Join-Path $tmp "kill-write-$PID.lock.job-1.json"
$jobsScript = Join-Path $PSScriptRoot 'heavy-jobs.ps1'
$jobsQ = $jobsScript.Replace("'", "''")
$recQ = $recFile.Replace("'", "''")
$unreadable = 0
$killRuns = 20
for ($i = 1; $i -le $killRuns; $i++) {
    Remove-Item -Force $recFile -ErrorAction SilentlyContinue
    $writer = "`$ErrorActionPreference = 'Stop'; . '$jobsQ'; `$j = [pscustomobject]@{ pid = 1; pidStart = 5; command = ('x' * 4000) } | ConvertTo-Json -Compress; while (`$true) { Write-HeavyRecordFile '$recQ' `$j }"
    $child = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-Command', $writer)
    $until = (Get-Date).AddSeconds(30)
    while (-not (Test-Path $recFile) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 20 }
    Start-Sleep -Milliseconds (Get-Random -Minimum 0 -Maximum 150)
    Stop-Process -Id $child.Id -Force -ErrorAction SilentlyContinue
    $child.WaitForExit()
    try { $got = Get-Content -Raw -LiteralPath $recFile -ErrorAction Stop | ConvertFrom-Json; if ($got.pidStart -ne 5) { $unreadable++ } } catch { $unreadable++ }
}
Check ($unreadable -eq 0) "a job record is never left unreadable by a run killed while it writes it ($unreadable of $killRuns)"
Remove-Item -Force "$recFile*" -ErrorAction SilentlyContinue

# 7. Two runs at once: whole rows, one each.
Reset-Log
$a = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 1')
$b = Start-Heavy @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 1')
$a.WaitForExit(60000) | Out-Null
$b.WaitForExit(60000) | Out-Null
$rows = @(Get-Rows)
Check ($rows.Count -eq 2 -and @($rows | Where-Object { $_.n -eq 10 -and $_.outcome -eq 'ok' }).Count -eq 2) "two runs at once leave two whole rows ($($rows.Count) rows)"

# 8. The file moves to heavy-log.1.csv at its limit, and a new one starts with the header.
$env:MAILCRANE_HEAVY_LOG_MAX_BYTES = '100'
$r = Invoke-Heavy @('powershell.exe', '-NoProfile', '-Command', 'exit 0')
Remove-Item Env:\MAILCRANE_HEAVY_LOG_MAX_BYTES
$rows = @(Get-Rows)
Check ((Test-Path $rotated) -and $rows.Count -eq 1 -and (Get-Content $logFile -TotalCount 1) -match '^started_utc') 'at its limit the log is rotated and a new one starts with the header'

Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS, Env:\MAILCRANE_HEAVY_REFUSALS_FILE, Env:\MAILCRANE_HEAVY_LOG_FILE, Env:\MAILCRANE_HEAVY_FREE_MB_FILE, Env:\MAILCRANE_HEAVY_JAVA_MB_FILE, Env:\MAILCRANE_HEAVY_FREE_DISK_GB, Env:\MAILCRANE_HEAVY_POLL_SECONDS, Env:\MAILCRANE_HEAVY_MEMORY_POLL_SECONDS, Env:\MAILCRANE_HEAVY_SAMPLE_SECONDS, Env:\DEV_SYNC_SEAT -ErrorAction SilentlyContinue
Remove-Item -Force $logFile, $rotated, $plenty, $javaFile -ErrorAction SilentlyContinue
Remove-Item -Force "${tmp}heavy-log-test-$PID.lock*" -ErrorAction SilentlyContinue
# (#2919 review) The record write copes with what 5.1 readers do and with a missing type.
$wfile = Join-Path $tmp "write-$PID.lock.job-1.json"
$wlock = Join-Path $tmp "write-$PID.lock"
$odd = "C:\work\$([char]0xE9)t$([char]0xE9)\wt"
$json = [pscustomobject]@{ pid = 1; pidStart = 5; dir = $odd } | ConvertTo-Json -Compress
Write-HeavyRecordFile $wfile $json
$back = @(Get-HeavyJobRecords $wlock)
Check ($back.Count -eq 1 -and $back[0].dir -eq $odd) "a non-ASCII path in a record reads back through Get-Content on this PowerShell ($($back | ConvertTo-Json -Compress))"
# A reader that holds the record open without FILE_SHARE_DELETE (what 5.1's Get-Content does): the update still lands.
$json2 = [pscustomobject]@{ pid = 1; pidStart = 6; dir = $odd } | ConvertTo-Json -Compress
$reader = [IO.File]::Open($wfile, 'Open', 'Read', 'ReadWrite')
try { Write-HeavyRecordFile $wfile $json2 } finally { $reader.Dispose() }
$back = @(Get-HeavyJobRecords $wlock)
Check ($back.Count -eq 1 -and $back[0].pidStart -eq 6) "a record write is not lost while a reader holds the record open ($($back | ConvertTo-Json -Compress))"
Check (@(Get-ChildItem -LiteralPath $tmp -Filter "write-$PID.lock.job-1.json.tmp-*" -ErrorAction SilentlyContinue).Count -eq 0) 'the temp file is gone after a write that fell back'
# No FleetFile type (csc blocked): the record is written in place, and the failure is cached.
$saved = $script:FleetFileFailed
$script:FleetFileFailed = $true
if ($true) {
    $json3 = [pscustomobject]@{ pid = 1; pidStart = 7; dir = $odd } | ConvertTo-Json -Compress
    Write-HeavyRecordFile $wfile $json3
    $back = @(Get-HeavyJobRecords $wlock)
    Check ($back.Count -eq 1 -and $back[0].pidStart -eq 7) 'without the FleetFile type the record is written in place'
}
$script:FleetFileFailed = $saved
Remove-Item -Force "$wfile*" -ErrorAction SilentlyContinue

if ($failed) { exit 1 }
Write-Host 'all heavy-log tests passed'
exit 0
