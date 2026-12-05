<#
.SYNOPSIS
Tests heavy.ps1's job objects and job records (#1673): -Cancel stops a process whose parent has already
exited (which `taskkill /T` never found), the watchdog stops what a finished run left running, and each
run's job record names its pid and target folder and gets its end and exit code.

.DESCRIPTION
Uses short sleeps, never a real build, on a private mutex and lock file. Exits 1 if a check fails.
#>
$ErrorActionPreference = 'Stop'
$heavy = Join-Path $PSScriptRoot 'heavy.ps1'
. (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
$failed = $false
function Check([bool] $ok, [string] $what, [string] $detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) "heavy-jobs-test-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-jobs-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $tmp 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $tmp 'refusals.csv'
'65536' | Set-Content (Join-Path $tmp 'free.txt')
$env:MAILCRANE_HEAVY_FREE_MB_FILE = Join-Path $tmp 'free.txt'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:DEV_SYNC_SEAT = 'jobs-test-seat'
$env:CARGO_TARGET_DIR = Join-Path $tmp 'target-jobs'
Remove-Item Env:\RUSTC_WRAPPER -ErrorAction SilentlyContinue

# A grandchild whose parent exits at once: the middle script starts it and returns. The grandchild writes
# its pid, then sleeps.
$grand = Join-Path $tmp 'grand.ps1'
'param($PidFile) $PID | Set-Content -LiteralPath $PidFile; Start-Sleep -Seconds 120' | Set-Content $grand
$middle = Join-Path $tmp 'middle.ps1'
"param(`$PidFile) Start-Process powershell.exe -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$grand', `$PidFile)" | Set-Content $middle
# The run's command: the middle script, then either a long sleep (to be cancelled) or an end at once.
$top = Join-Path $tmp 'top.ps1'
"param(`$PidFile, [int] `$Sleep) & powershell.exe -NoProfile -ExecutionPolicy Bypass -File '$middle' `$PidFile; Start-Sleep -Seconds `$Sleep; exit 0" | Set-Content $top
# A stand-in for adb's server, a daemon shared by every seat: ping.exe under adb's name, started by a run
# and left behind.
$adb = Join-Path $tmp 'adb.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\PING.EXE') $adb
$daemonTop = Join-Path $tmp 'daemon-top.ps1'
"param(`$PidFile) (Start-Process '$adb' -PassThru -WindowStyle Hidden -ArgumentList '-n', '120', '127.0.0.1').Id | Set-Content -LiteralPath `$PidFile; exit 0" | Set-Content $daemonTop

function Start-Run([string] $Name, [int] $Sleep) {
    $pidFile = Join-Path $tmp "$Name.pid"
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp "$Name.out") `
        -RedirectStandardError (Join-Path $tmp "$Name.err") -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $top, $pidFile, "$Sleep")
    $null = $p.Handle
    $until = (Get-Date).AddSeconds(30)
    while (-not (Test-Path $pidFile) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    $grandPid = if (Test-Path $pidFile) { [int](Get-Content -Raw $pidFile) } else { 0 }
    return [pscustomobject]@{ Process = $p; GrandPid = $grandPid; Name = $Name }
}
function Wait-Gone([int] $Id, [int] $Seconds) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Process -Id $Id -ErrorAction SilentlyContinue) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    return -not (Get-Process -Id $Id -ErrorAction SilentlyContinue)
}
function Get-Output($Run) {
    (@('out', 'err') | ForEach-Object { $f = Join-Path $tmp "$($Run.Name).$_"; if (Test-Path $f) { Get-Content $f } }) -join "`n"
}

$grandPids = @()
try {
    # 1. -Cancel stops the whole job, a grandchild whose parent has exited included.
    $run = Start-Run 'cancel' 120
    $grandPids += $run.GrandPid
    $parentGone = $run.GrandPid -and -not (Get-CimInstance Win32_Process -Filter "ProcessId = $($run.GrandPid)" |
            ForEach-Object { Get-Process -Id $_.ParentProcessId -ErrorAction SilentlyContinue })
    Check ($run.GrandPid -gt 0 -and $parentGone) 'the grandchild is running and its parent has exited' (Get-Output $run)
    $lock = Get-Content -Raw $env:MAILCRANE_HEAVY_LOCK_FILE | ConvertFrom-Json
    $record = Get-Content -Raw -ErrorAction SilentlyContinue (Get-HeavyJobRecordPath $env:MAILCRANE_HEAVY_LOCK_FILE ([int]$lock.pid)) | ConvertFrom-Json
    Check ([int]$record.pid -eq [int]$lock.pid -and [long]$record.pidStart -eq [long]$lock.pidStart -and $record.seat -eq 'jobs-test-seat' -and
        $record.target -eq $env:CARGO_TARGET_DIR -and $null -eq $record.endedTicks -and "$($record.command)" -like 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File *') `
        'a running job has its record: pid, seat, target folder, no end yet' ($record | ConvertTo-Json)
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel) -join "`n"
    $code = $LASTEXITCODE
    Check ($code -eq 0 -and (Wait-Gone $run.GrandPid 10)) "-Cancel stops a process whose parent had exited (exit $code)" $out
    Check ($run.Process.WaitForExit(15000)) 'the cancelled run has ended'
    $records = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { [int]$_.pid -eq [int]$lock.pid })
    Check ($records.Count -eq 1 -and $null -ne $records[0].endedTicks -and $records[0].exit -eq 'cancelled') "a cancelled run's record says so" ($records | ConvertTo-Json)

    # 2. A run that ends by itself: the watchdog stops what it left running, and the record has the exit.
    $run = Start-Run 'leftover' 0
    $grandPids += $run.GrandPid
    Check ($run.GrandPid -gt 0) 'the leftover grandchild started' (Get-Output $run)
    Check ($run.Process.WaitForExit(30000) -and $run.Process.ExitCode -eq 0) 'the run ends by itself with exit 0' (Get-Output $run)
    Check (Wait-Gone $run.GrandPid 15) 'the watchdog stops what a finished run left running'
    # The record is the inner run's (heavy.ps1 relaunches itself in a child): the one after the cancelled run's.
    $records = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { [int]$_.pid -ne [int]$lock.pid })
    Check ($records.Count -eq 1 -and $null -ne $records[0].endedTicks -and "$($records[0].exit)" -eq '0' -and
        [long]$records[0].endedTicks -ge [long]$records[0].sinceTicks) "a finished run's record has its end and exit 0" ($records | ConvertTo-Json)
    Check (-not (Test-HeavyJobAlive ([int]$records[0].pid) ([long]$records[0].pidStart))) "a finished run's record reads as not alive"

    # 3. A shared daemon a run started (adb's server) is in its job but left running when the run ends.
    $pidFile = Join-Path $tmp 'daemon.pid'
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $daemonTop, $pidFile)
    $null = $p.Handle
    Check ($p.WaitForExit(30000) -and (Test-Path $pidFile)) 'the run that starts the daemon ends'
    $daemonPid = if (Test-Path $pidFile) { [int](Get-Content -Raw $pidFile) } else { 0 }
    $grandPids += $daemonPid
    Start-Sleep -Seconds 4
    Check ($daemonPid -gt 0 -and (Get-Process -Id $daemonPid -ErrorAction SilentlyContinue)) "the watchdog leaves a shared daemon (adb) running"

    # 4. Stop-HeavyJob with no such job says so and stops nothing.
    Check (-not (Stop-HeavyJob $PID 1)) 'Stop-HeavyJob without a job returns false'
    Check ([bool](Get-Process -Id $PID -ErrorAction SilentlyContinue)) 'and stops nothing'
} finally {
    foreach ($g in $grandPids) { if ($g) { Stop-Process -Id $g -Force -ErrorAction SilentlyContinue } }
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel *> $null
    Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS, Env:\MAILCRANE_HEAVY_REFUSALS_FILE,
        Env:\MAILCRANE_HEAVY_FREE_MB_FILE, Env:\MAILCRANE_HEAVY_FREE_DISK_GB, Env:\DEV_SYNC_SEAT, Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}

if ($failed) { exit 1 }
Write-Output 'ok'
