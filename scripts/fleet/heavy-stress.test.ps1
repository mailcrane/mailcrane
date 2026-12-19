<#
.SYNOPSIS
Tests heavy.ps1's refusal of stress runs (#2013): a run with -Repeat (or a repeat loop in its command) is
refused with exit 4 while another heavy job waits for a slot, and runs when none waits.

.DESCRIPTION
A fake job record names this test's own process as the queued job; the stress runs use a plain command,
never a real build. Exits 1 if any check fails.
#>
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
. (Join-Path $PSScriptRoot 'heavy-test-free.ps1')   # Set-FreeMB (#2576)
$heavy = Join-Path $PSScriptRoot 'heavy.ps1'
$failed = $false
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}
$tmp = Join-Path ([IO.Path]::GetTempPath()) "heavy-stress-test-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-stress-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $tmp 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $tmp 'refusals.csv'
Set-FreeMB (Join-Path $tmp 'free.txt') 65536
$env:MAILCRANE_HEAVY_FREE_MB_FILE = Join-Path $tmp 'free.txt'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:DEV_SYNC_SEAT = 'stress-test-seat'
$env:CARGO_TARGET_DIR = Join-Path $tmp 'target'

$startTicks = [long](Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
$recordPath = "$($env:MAILCRANE_HEAVY_LOCK_FILE).job-$PID.json"
function Set-QueuedRecord([string] $Command, [bool] $Stress = $false, [bool] $Waiting = $true) {
    [pscustomobject]@{ pid = $PID; pidStart = $startTicks; seat = 'other-seat'; dir = $tmp; command = $Command
        target = $null; sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $null; exit = $null
        stress = $Stress; waiting = $Waiting } |
        ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $recordPath
}
function Invoke-Heavy([string[]] $Cmd) {
    $ErrorActionPreference = 'Continue'
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy @Cmd 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
$plain = @('cmd.exe', '/c', 'echo', 'ok')

try {
    Set-QueuedRecord 'cargo xtask ci'
    $r = Invoke-Heavy ($plain + '-Repeat' + '5')
    Check ($r.Code -eq 4 -and $r.Out -match 'stress run refused') 'a -Repeat run is refused (exit 4) while a merge-path job waits' $r.Out
    foreach ($loop in @('for ($i = 0; $i -lt 3; $i++) { 1 }', 'foreach ($i in 1..5) { 1 }', 'for i in $(seq 5); do x; done',
            'for i in {1..5}; do x; done', 'while true; do x; done', 'for /L %i in (1,1,5) do x')) {
        $r = Invoke-Heavy ($plain + $loop)
        Check ($r.Code -eq 4 -and $r.Out -match 'stress run refused') "an explicit-count loop is refused: $loop" $r.Out
    }
    foreach ($once in @('foreach ($p in ''a'',''b'') { 1 }', 'for p in core store; do x; done', 'for %p in (a b) do x')) {
        $r = Invoke-Heavy ($plain + $once)
        Check ($r.Code -eq 0) "a one-pass loop over names is not a stress run: $once" $r.Out
    }
    $r = Invoke-Heavy $plain
    Check ($r.Code -eq 0) 'a normal run still goes ahead' $r.Out
    Set-QueuedRecord 'powershell -Command for' $true
    $r = Invoke-Heavy ($plain + '-Repeat' + '5')
    Check ($r.Code -eq 0) 'a waiting job the record marks as stress (its command cut short) does not block a stress run' $r.Out
    Set-QueuedRecord 'cargo test' $false $false
    $r = Invoke-Heavy ($plain + '-Repeat' + '5')
    Check ($r.Code -eq 0) 'a live job that holds a slot or serves (waiting false) does not block a stress run' $r.Out
    Remove-Item -Force $recordPath
    $r = Invoke-Heavy ($plain + '-Repeat' + '5')
    Check ($r.Code -eq 0) 'a stress run goes ahead when nothing waits' $r.Out
    # The record a run writes itself says it is waiting, and whether it is stress.
    $env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-stress-hold-$PID"
    $hold = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy, 'powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 12')
    $until = (Get-Date).AddSeconds(90); $rec = $null
    while ((Get-Date) -lt $until -and -not $rec) {
        Start-Sleep -Milliseconds 300
        $rec = Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { "$($_.command)" -match 'Start-Sleep' -and $null -eq $_.endedTicks -and $_.waiting -eq $false } | Select-Object -First 1
    }
    Check ([bool]$rec -and $rec.stress -eq $false) 'a running job'"'"'s own record says waiting false and stress false'
    $null = $hold.WaitForExit(120000)
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
if ($failed) { exit 1 }
