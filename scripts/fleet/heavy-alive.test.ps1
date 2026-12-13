<#
.SYNOPSIS
Tests Test-HeavyJobAlive (#1887): a record with an end is never live, a pid reused by a process that started
later is another process, a start time that can't be read counts only for a name a job runs as, and a
genuinely live job stays live.

.EXAMPLE
scripts/fleet/heavy-alive.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
$failed = 0
function Assert-Equal($Expected, $Actual, [string] $What) {
    if ("$Expected" -ne "$Actual") { Write-Host "FAIL: $What`: expected $Expected, got $Actual" -ForegroundColor Red; $script:failed++ }
}

$me = Get-Process -Id $PID
$start = [long]$me.StartTime.ToUniversalTime().Ticks

Assert-Equal $true (Test-HeavyJobAlive $PID $start) 'a genuinely live job (this process, its recorded start) is live'
Assert-Equal $true (Test-HeavyJobAlive $PID ($start + 5000)) 'a start a few ticks off (WMI vs StartTime) is still live'
Assert-Equal $true (Test-HeavyJobAlive $PID $start $null) 'an endedTicks of null is live'
Assert-Equal $false (Test-HeavyJobAlive $PID $start ([DateTime]::UtcNow.Ticks)) 'a record with endedTicks is never live, though its pid runs with the recorded start'
Assert-Equal $false (Test-HeavyJobAlive $PID $start ([long]1)) 'a record with any endedTicks is not live'
# A pid reused: the process running under it started after (or before) the recorded start.
Assert-Equal $false (Test-HeavyJobAlive $PID ($start - 600000000)) 'a pid now held by a process that started a minute after the record is not live'
Assert-Equal $false (Test-HeavyJobAlive $PID ($start + 600000000)) 'a recorded start that is not the process''s is not live'
Assert-Equal $false (Test-HeavyJobAlive 0 $start) 'pid 0 is not live'
Assert-Equal $false (Test-HeavyJobAlive 2147483000 $start) 'a pid that does not run is not live'

# Unreadable start times: the name decides.
foreach ($n in 'cargo', 'cargo.exe', 'rustc.exe', 'java', 'gradle', 'gradlew', 'pwsh', 'powershell.exe') { Assert-Equal $true (Test-HeavyJobProcessName $n) "$n may be a job" }
foreach ($n in 'svchost', 'svchost.exe', 'DSRHost', 'System', '', 'cargo-helper-x') { Assert-Equal $false (Test-HeavyJobProcessName $n) "'$n' is not a job" }
# A real process whose start time can't be read: System (pid 4) throws on StartTime from a normal shell.
$sys = Get-Process -Id 4 -ErrorAction SilentlyContinue
if ($sys) {
    $readable = $true
    try { [void]$sys.StartTime } catch { $readable = $false }
    if (-not $readable) { Assert-Equal $false (Test-HeavyJobAlive 4 $start) 'an unreadable-start system process under a reused pid is not live' }
}

if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Output 'ok'
