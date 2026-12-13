<#
.SYNOPSIS
Tests heavy.ps1's refusal of stress runs (#2013): a run with -Repeat (or a repeat loop in its command) is
refused with exit 4 while another heavy job waits for a slot, and runs when none waits.

.DESCRIPTION
A fake job record names this test's own process as the queued job; the stress runs use a plain command,
never a real build. Exits 1 if any check fails.
#>
$ErrorActionPreference = 'Stop'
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
'65536' | Set-Content (Join-Path $tmp 'free.txt')
$env:MAILCRANE_HEAVY_FREE_MB_FILE = Join-Path $tmp 'free.txt'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:DEV_SYNC_SEAT = 'stress-test-seat'
$env:CARGO_TARGET_DIR = Join-Path $tmp 'target'

$startTicks = [long](Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
$recordPath = "$($env:MAILCRANE_HEAVY_LOCK_FILE).job-$PID.json"
function Set-QueuedRecord([string] $Command) {
    [pscustomobject]@{ pid = $PID; pidStart = $startTicks; seat = 'other-seat'; dir = $tmp; command = $Command
        target = $null; sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $null; exit = $null } |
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
    $r = Invoke-Heavy @('powershell.exe', '-NoProfile', '-Command', 'for ($i = 0; $i -lt 3; $i++) { 1 }')
    Check ($r.Code -eq 4 -and $r.Out -match 'stress run refused') 'a command with a repeat loop is refused too' $r.Out
    $r = Invoke-Heavy $plain
    Check ($r.Code -eq 0) 'a normal run still goes ahead' $r.Out
    Set-QueuedRecord 'powershell -Command for ($i=0;$i -lt 10;$i++){ 1 }'
    $r = Invoke-Heavy ($plain + '-Repeat' + '5')
    Check ($r.Code -eq 0) 'a waiting repeat-loop job does not block a stress run' $r.Out
    Set-QueuedRecord 'cargo test -Repeat 10'
    $r = Invoke-Heavy ($plain + '-Repeat' + '5')
    Check ($r.Code -eq 0) 'another stress run waiting does not block a stress run' $r.Out
    Remove-Item -Force $recordPath
    $r = Invoke-Heavy ($plain + '-Repeat' + '5')
    Check ($r.Code -eq 0) 'a stress run goes ahead when nothing waits' $r.Out
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
if ($failed) { exit 1 }
