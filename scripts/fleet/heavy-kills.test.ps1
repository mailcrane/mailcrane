<#
.SYNOPSIS
Tests heavy.ps1's kill log (#1589): a run killed or ended without a normal exit gets exactly one row in
heavy-kills.csv, and a run that exits 0 or fails in the ordinary way gets none.

.DESCRIPTION
Real heavy.ps1 runs with fake children (small scripts that exit with a code). The expected rows are written by hand
from the inputs. Free memory is read from a file the child rewrites, so the start and end readings differ. The
file's columns: time_utc,seat,command_class,exit,run_s,free_mb_start,free_mb_end.

.EXAMPLE
scripts/fleet/heavy-kills.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$heavy = Join-Path $here 'heavy.ps1'
. (Join-Path $here 'heavy-jobs.ps1')
. (Join-Path $here 'heavy-log.ps1')
. (Join-Path $here 'heavy-test-free.ps1')   # Set-FreeMB: an atomic write of the free-memory file (#2576)
$dir = Join-Path ([IO.Path]::GetTempPath()) "heavy-kills-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$names = 'MAILCRANE_HEAVY_MUTEX', 'MAILCRANE_HEAVY_LOCK_FILE', 'MAILCRANE_HEAVY_KILLS_FILE', 'MAILCRANE_HEAVY_KILLS_MAX_BYTES',
    'MAILCRANE_HEAVY_FREE_MB_FILE', 'MAILCRANE_HEAVY_FREE_DISK_GB', 'MAILCRANE_HEAVY_NO_SCCACHE', 'MAILCRANE_HEAVY_WATCH_SECONDS',
    'MAILCRANE_HEAVY_SAMPLE_SECONDS', 'MAILCRANE_HEAVY_REFUSALS_FILE', 'DEV_SYNC_SEAT'
$saved = @{}
foreach ($n in $names) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-kills-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $dir 'heavy.lock'
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_SAMPLE_SECONDS = '0.2'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $dir 'refusals.csv'
$free = Join-Path $dir 'free.txt'
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $free
$csv = Join-Path $dir 'kills.csv'
$rotated = Join-Path $dir 'kills.1.csv'
$env:MAILCRANE_HEAVY_KILLS_FILE = $csv
$header = 'time_utc,seat,command_class,exit,run_s,free_mb_start,free_mb_end'
$ctrlC = -1073741510

# A fake child: sleeps a second, rewrites the free-memory file to 900, then exits with the code.
function New-Child([string] $Name, [string] $Body) {
    $path = Join-Path $dir "$Name.ps1"
    Set-Content -LiteralPath $path -Value $Body -Encoding ascii
    return $path
}
$freeEsc = $free.Replace("'", "''")
$exit0 = New-Child 'exit0' 'exit 0'
$exit1 = New-Child 'exit1' 'exit 1'
$helperEsc = (Join-Path $here 'heavy-test-free.ps1').Replace("'", "''")
$killed = New-Child 'killed' "Start-Sleep -Seconds 1; . '$helperEsc'; Set-FreeMB '$freeEsc' 900; exit $ctrlC"
$sleeper = New-Child 'sleeper' 'Start-Sleep -Seconds 60'

function New-HeavyProcess([string] $Child) {
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$heavy`" powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$Child`""
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    return [Diagnostics.Process]::Start($psi)
}
function Invoke-Heavy([string] $Child) {
    Set-FreeMB $free 65536
    $proc = New-HeavyProcess $Child
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    $proc.WaitForExit()
    [pscustomobject]@{ Code = $proc.ExitCode; Out = $out.Result; Err = $err.Result }
}
function Get-Lines([string] $Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    return @([IO.File]::ReadAllText($Path) -split "`r`n" | Where-Object { $_ })
}
function Reset-Kills { Remove-Item -Force -LiteralPath $csv, $rotated -ErrorAction SilentlyContinue }
$timeRe = '\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z'

try {
    $env:DEV_SYNC_SEAT = 'kills-seat'

    # Exit 0 and an ordinary failure write no row.
    Reset-Kills
    $r = Invoke-Heavy $exit0
    Check ($r.Code -eq 0) "exit 0 stays 0 (got $($r.Code)): $($r.Out)$($r.Err)"
    $r = Invoke-Heavy $exit1
    Check ($r.Code -eq 1) "exit 1 stays 1 (got $($r.Code)): $($r.Out)$($r.Err)"
    Check (-not (Test-Path -LiteralPath $csv)) 'exit 0 and exit 1 write no kill row'

    # A kill code (Ctrl-C): one row, with the free memory at the start and at the end.
    $r = Invoke-Heavy $killed
    Check ($r.Code -eq $ctrlC) "a Ctrl-C exit is passed on (got $($r.Code)): $($r.Out)$($r.Err)"
    $lines = Get-Lines $csv
    Check ($lines.Count -eq 2 -and $lines[0] -eq $header) "the file has the header once, then one row (got $($lines -join ' | '))"
    if ($lines.Count -ge 2) {
        Check ($lines[1] -match "^$timeRe,kills-seat,other,-1073741510,\d+(\.\d)?,65536,900$") "the row holds the code and both free readings (got '$($lines[1])')"
    }
    $bytes = if (Test-Path -LiteralPath $csv) { [IO.File]::ReadAllBytes($csv) } else { @() }
    Check (-not ($bytes.Count -ge 3 -and $bytes[0] -eq 0xEF)) 'no byte order mark'

    # A second kill adds a row, not another header; a seat with a comma, a quote and a non-ASCII letter is cleaned.
    $env:DEV_SYNC_SEAT = 'de,v' + [char]0x00E9 + '"x'
    $r = Invoke-Heavy $killed
    $lines = Get-Lines $csv
    Check ($lines.Count -eq 3 -and @($lines | Where-Object { $_ -eq $header }).Count -eq 1) "a second kill adds one row and no header (got $($lines.Count) lines)"
    if ($lines.Count -ge 3) {
        Check ($lines[2] -match "^$timeRe,de_v__x,other,-1073741510,") "the seat is cleaned (got '$($lines[2])')"
        Check (($lines[2] -split ',').Count -eq 7) "no field holds a comma (got '$($lines[2])')"
    }
    $env:DEV_SYNC_SEAT = 'kills-seat'

    # A run killed from outside: its watchdog writes exactly one row, with no exit code.
    Reset-Kills
    Set-FreeMB $free 65536
    $proc = New-HeavyProcess $sleeper
    $null = $proc.StandardOutput.ReadToEndAsync()
    $null = $proc.StandardError.ReadToEndAsync()
    $rec = $null
    $until = (Get-Date).AddSeconds(180)
    while (-not $rec -and (Get-Date) -lt $until) {
        $rec = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { $null -eq $_.endedTicks -and $_.heldTicks }) | Select-Object -First 1
        if (-not $rec) { Start-Sleep -Milliseconds 200 }
    }
    Check ([bool]$rec) 'the run holds a slot and has a job record'
    if ($rec) {
        Start-Sleep -Seconds 1
        Set-FreeMB $free 777
        Stop-Process -Id ([int]$rec.pid) -Force -ErrorAction SilentlyContinue
    }
    $proc.WaitForExit(120000) | Out-Null
    $until = (Get-Date).AddSeconds(120)
    while (@(Get-Lines $csv).Count -lt 2 -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    Start-Sleep -Seconds 2
    $lines = Get-Lines $csv
    Check ($lines.Count -eq 2) "a watchdog kill writes exactly one row (got $($lines.Count - 1))"
    if ($lines.Count -ge 2) {
        Check ($lines[1] -match "^$timeRe,kills-seat,other,,\d+(\.\d)?,65536,777$") "the row has an empty exit and both readings (got '$($lines[1])')"
    }

    # A run killed while it still waits for a slot never ran: no kill row (review, #1589). A holder takes the slot,
    # a second run waits behind it and is killed; only when the holder is killed too does a row appear (its own).
    # The holder's child sleeps until the test deletes a gate file, not for a fixed time (#2749): on a loaded runner
    # the waiter's start can take longer than any fixed sleep, and the holder would end first, so the waiter would
    # take the slot itself and never show as waiting.
    Reset-Kills
    Set-FreeMB $free 65536
    $gate = Join-Path $dir 'holder-gate'
    Set-Content -LiteralPath $gate -Value 'hold' -Encoding ascii
    $gateEsc = $gate.Replace("'", "''")
    $gated = New-Child 'gated' "while (Test-Path -LiteralPath '$gateEsc') { Start-Sleep -Milliseconds 200 }"
    $holder = New-HeavyProcess $gated
    $null = $holder.StandardOutput.ReadToEndAsync()
    $null = $holder.StandardError.ReadToEndAsync()
    $until = (Get-Date).AddSeconds(180)
    $held = $null
    while (-not $held -and (Get-Date) -lt $until) {
        $held = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { $null -eq $_.endedTicks -and $_.heldTicks }) | Select-Object -First 1
        if (-not $held) { Start-Sleep -Milliseconds 200 }
    }
    Check ([bool]$held) 'the holder gets a slot and a job record before the waiter starts'
    $waiter = $null
    $wrec = $null
    if ($held) {
        $waiter = New-HeavyProcess $sleeper
        $null = $waiter.StandardOutput.ReadToEndAsync()
        $null = $waiter.StandardError.ReadToEndAsync()
        $until = (Get-Date).AddSeconds(180)
        while (-not $wrec -and (Get-Date) -lt $until) {
            $wrec = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { $null -eq $_.endedTicks -and -not $_.heldTicks -and [int]$_.pid -ne [int]$held.pid }) | Select-Object -First 1
            if (-not $wrec) { Start-Sleep -Milliseconds 200 }
        }
        if (-not $wrec) {
            $seen = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | ForEach-Object { "pid=$($_.pid) heldTicks=$($_.heldTicks) endedTicks=$($_.endedTicks)" }) -join '; '
            Check $false "the waiting run has no job record without heldTicks (holder pid $($held.pid) present; records seen: $seen)"
        }
    }
    if ($wrec) { Stop-Process -Id ([int]$wrec.pid) -Force -ErrorAction SilentlyContinue }
    if ($waiter) { $waiter.WaitForExit(120000) | Out-Null }
    if ($wrec) {
        # The signal that its watchdog has handled it: the record is ended or gone. A deadline, not a fixed sleep.
        $until = (Get-Date).AddSeconds(120)
        while ((Get-Date) -lt $until) {
            $cur = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { [int]$_.pid -eq [int]$wrec.pid }) | Select-Object -First 1
            if (-not $cur -or $cur.endedTicks) { break }
            Start-Sleep -Milliseconds 200
        }
        Start-Sleep -Seconds 1
        Check (@(Get-Lines $csv).Count -eq 0) "a run killed while it waits for a slot writes no kill row (got $(@(Get-Lines $csv).Count) lines)"
    }
    if ($held) {
        Stop-Process -Id ([int]$held.pid) -Force -ErrorAction SilentlyContinue
        $holder.WaitForExit(120000) | Out-Null
        $until = (Get-Date).AddSeconds(120)
        while (@(Get-Lines $csv).Count -lt 2 -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
        Check (@(Get-Lines $csv).Count -eq 2) "the holder killed after it gets exactly one row (got $(@(Get-Lines $csv).Count - 1))"
    }
    # Whatever happened above, no run outlives the test.
    Remove-Item -Force -LiteralPath $gate -ErrorAction SilentlyContinue   # after the kill, so the child never ends by itself first
    foreach ($leftover in @($proc, $holder, $waiter)) { if ($leftover -and -not $leftover.HasExited) { try { $leftover.Kill() } catch { } } }

    # The end reading is taken as the gate takes it: 3 tries of the perf counter, then the OS's free memory (review, #1589).
    $savedFile = $env:MAILCRANE_HEAVY_FREE_MB_FILE
    Remove-Item Env:\MAILCRANE_HEAVY_FREE_MB_FILE -ErrorAction SilentlyContinue
    $script:perfCalls = 0
    function global:Get-CimInstance {
        [CmdletBinding()] param([Parameter(Position = 0)] [string] $ClassName)
        if ($ClassName -like '*PerfOS_Memory') {
            $script:perfCalls++
            if ($script:perfFails -ge $script:perfCalls) { return [pscustomobject]@{ AvailableMBytes = 0 } }
            return [pscustomobject]@{ AvailableMBytes = 1234 }
        }
        return [pscustomobject]@{ FreePhysicalMemory = 2048000 }
    }
    try {
        $script:perfFails = 2; $script:perfCalls = 0
        Check ((Read-HeavyFreeMB) -eq 1234 -and $script:perfCalls -eq 3) "a perf counter that reads 0 twice is retried (calls $($script:perfCalls))"
        $script:perfFails = 9; $script:perfCalls = 0
        Check ((Read-HeavyFreeMB) -eq 2000) 'a perf counter that never reads falls back to the OS free memory (2048000 KB is 2000 MB)'
    } finally {
        Remove-Item Function:\global:Get-CimInstance -ErrorAction SilentlyContinue
        $env:MAILCRANE_HEAVY_FREE_MB_FILE = $savedFile
    }

    # -Release logs a killed run with an empty end reading: the memory then isn't the run's end.
    Reset-Kills
    $rec = Join-Path $dir 'release-record.json'
    Set-Content -LiteralPath $rec -Encoding utf8 -Value (([pscustomobject]@{ pid = 2147480002; pidStart = 99; seat = 'kills-seat'; command = 'cargo test'; class = 'cargo-test'; sinceTicks = 637000000000000000; heldTicks = 637000000010000000; endedTicks = 637000000020000000; exit = 'killed'; freeMb = 4000 }) | ConvertTo-Json -Compress)
    Add-HeavyLogRowForRecord $rec @('released', 'killed', 'stopped') $env:MAILCRANE_HEAVY_MUTEX
    $lines = Get-Lines $csv
    Check ($lines.Count -eq 2 -and $lines[1] -match ',cargo-test,,1,4000,$') "a killed run logged by -Release has an empty free_mb_end (got '$($lines -join ' | ')')"

    # Rotation: a file at the maximum moves to .1.csv; a maximum that is not a number means 1 MB.
    Reset-Kills
    [IO.File]::WriteAllText($csv, ('x' * 400))
    $env:MAILCRANE_HEAVY_KILLS_MAX_BYTES = 'many'
    $r = Invoke-Heavy $killed
    Check (-not (Test-Path -LiteralPath $rotated)) 'a maximum that is not a number does not rotate a small file'
    Reset-Kills
    [IO.File]::WriteAllText($csv, ('x' * 400))
    $env:MAILCRANE_HEAVY_KILLS_MAX_BYTES = '300'
    $r = Invoke-Heavy $killed
    Check ((Test-Path -LiteralPath $rotated) -and ([IO.File]::ReadAllText($rotated)).Length -eq 400) 'a file over the maximum moves to the .1 file'
    $lines = Get-Lines $csv
    Check ($lines.Count -eq 2 -and $lines[0] -eq $header) "the new file starts with the header and the row (got $($lines -join ' | '))"
    Remove-Item Env:\MAILCRANE_HEAVY_KILLS_MAX_BYTES

    # An unwritable file: one line on stderr, the run's exit code stays.
    $blocker = Join-Path $dir 'blocker'
    Set-Content -LiteralPath $blocker -Value 'x'
    $env:MAILCRANE_HEAVY_KILLS_FILE = Join-Path $blocker 'kills.csv'
    $r = Invoke-Heavy $killed
    Check ($r.Code -eq $ctrlC) "an unwritable kill log doesn't change the exit code (got $($r.Code))"
    Check ($r.Err -match "heavy: couldn't record the kill") "an unwritable kill log is reported on stderr (got '$($r.Err)')"

    # With the test's own mutex and no file named, nothing is written to a real file.
    Remove-Item Env:\MAILCRANE_HEAVY_KILLS_FILE
    $r = Invoke-Heavy $killed
    Check ($r.Code -eq $ctrlC -and -not $r.Err) "with no file named a test writes nothing and says nothing (got '$($r.Err)')"
} finally {
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
