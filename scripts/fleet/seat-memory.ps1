<#
.SYNOPSIS
Lists each fleet seat's Claude Code process with its memory, and flags the seats to restart (#723, #474
rule 92): over -ThresholdMB, or growing over -GrowthMBPerHour since the last run.

.DESCRIPTION
A seat is found by its command line, which start-fleet.ps1 gives every seat (`claude … -n mailbot.<seat>`),
never by process name alone, so a Claude Code window the maintainer opened by hand is never listed or
touched. Memory is the process's working set. Free memory is the system's available memory.

Each run saves the seats' numbers in .worktrees/seat-memory.json, so the next run can say how fast each
seat grows (MB an hour).

The functions are shared with start-fleet.ps1 -Restart (dot-source with $env:MAILCRANE_SEAT_MEMORY_LIB=1).
For the tests, -ProcessFile is a JSON list shaped like Win32_Process (ProcessId, ParentProcessId, Name,
CommandLine, WorkingSetSize), -FreeMB the free memory to assume, -StateFile the state file and -Now the
time.

Exit codes: 0 nothing to restart, 1 at least one seat flagged, 2 an error.

.EXAMPLE
scripts/fleet/seat-memory.ps1
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [double] $ThresholdMB = 600,
    [double] $GrowthMBPerHour = 100,
    [string] $ProcessFile,
    [double] $FreeMB = -1,
    [string] $StateFile,
    [string] $Now
)

# The processes to look at: Win32_Process, or a test file.
function Get-FleetProcessList([string] $File) {
    if ($File) { return @(Get-Content -Raw -LiteralPath $File | ConvertFrom-Json | ForEach-Object { $_ }) }
    return @(Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, CommandLine, WorkingSetSize)
}

# Each seat's Claude Code process: the one whose command line names `-n mailbot.<seat>`.
function Get-SeatProcesses($Processes) {
    foreach ($p in @($Processes)) {
        $cmd = "$($p.CommandLine)"
        if ($cmd -notmatch '(?i)\bclaude\b') { continue }
        $m = [regex]::Match($cmd, "(?:^|\s)-n\s+'?""?mailbot\.([a-z0-9]+)")
        if (-not $m.Success) { continue }
        [pscustomobject]@{
            seat = $m.Groups[1].Value; pid = [int]$p.ProcessId; parent = [int]$p.ParentProcessId
            mb = [math]::Round([double]$p.WorkingSetSize / 1MB, 0)
        }
    }
}

# Whether a PowerShell command line is the window start-fleet.ps1 opened for $Seat: `-NoExit
# -EncodedCommand <base64>` whose script sets `$env:DEV_SYNC_SEAT = '<seat>'`. A terminal the maintainer
# opened by hand never matches, so it's never closed (review's finding on #783).
function Test-StartFleetWindow([string] $CommandLine, [string] $Seat) {
    $m = [regex]::Match($CommandLine, '(?i)-NoExit\s+-EncodedCommand\s+([A-Za-z0-9+/=]+)')
    if (-not $m.Success) { return $false }
    try { $script = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($m.Groups[1].Value)) } catch { return $false }
    return $script.Contains("`$env:DEV_SYNC_SEAT = '$Seat'")
}

# The window to close for a seat: the PowerShell process start-fleet opened, which is the parent of the
# seat's claude process. $null when the seat isn't running, or its parent isn't start-fleet's window.
function Find-SeatWindow($Processes, [string] $Seat) {
    $seatProc = @(Get-SeatProcesses $Processes | Where-Object { $_.seat -eq $Seat })
    if ($seatProc.Count -ne 1) { return $null }
    $parent = @($Processes | Where-Object { [int]$_.ProcessId -eq $seatProc[0].parent })
    if ($parent.Count -ne 1 -or "$($parent[0].Name)" -notmatch '(?i)^(powershell|pwsh)(\.exe)?$') { return $null }
    if (-not (Test-StartFleetWindow "$($parent[0].CommandLine)" $Seat)) { return $null }
    return [pscustomobject]@{ seat = $Seat; window = [int]$parent[0].ProcessId; claude = $seatProc[0].pid }
}

# Why a restart must not happen now, or $null when it may.
function Get-RestartRefusal([string] $Seat, [bool] $Confirmed, $Window, [string] $HeavyHolder) {
    if ($Seat -eq 'lead') { return "the lead doesn't restart itself: the maintainer restarts the lead's window by hand" }
    if (-not $Confirmed) { return "add -Confirm once mailbot.$Seat has said 'ready to restart' (work pushed, board task current, no heavy job)" }
    if (-not $Window) { return "mailbot.$Seat isn't running as a start-fleet window (no claude process with '-n mailbot.$Seat' under a PowerShell window)" }
    if ($HeavyHolder -and $HeavyHolder -eq "mailbot.$Seat") { return "mailbot.$Seat holds the heavy-job mutex: wait for its job to end (or heavy.ps1 -Cancel from that seat)" }
    return $null
}

# The seat named in heavy.ps1's lock file, or ''.
function Get-HeavyHolder {
    $lock = Join-Path $env:LOCALAPPDATA 'mailcrane\heavy.lock'
    if (-not (Test-Path -LiteralPath $lock)) { return '' }
    try { return "$((Get-Content -Raw -LiteralPath $lock | ConvertFrom-Json).seat)" } catch { return '' }
}

if ($env:MAILCRANE_SEAT_MEMORY_LIB -eq '1') { return }

# --- Report ---
$time = if ($Now) { [datetime]::Parse($Now, [Globalization.CultureInfo]::InvariantCulture).ToUniversalTime() } else { [datetime]::UtcNow }
if (-not $StateFile) {
    $common = & git rev-parse --path-format=absolute --git-common-dir 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $common) { Write-Output 'seat-memory: error: run this inside the mailcrane repository.'; exit 2 }
    $StateFile = Join-Path (Split-Path ($common -replace '/', '\') -Parent) '.worktrees\seat-memory.json'
}
$previous = @{}
if (Test-Path -LiteralPath $StateFile) {
    try { (Get-Content -Raw -LiteralPath $StateFile | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $previous[$_.Name] = $_.Value } } catch { }
}

$seats = @(Get-SeatProcesses (Get-FleetProcessList $ProcessFile) | Sort-Object mb -Descending)
$free = if ($FreeMB -ge 0) { $FreeMB } else { [math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB, 0) }

$flagged = 0
$state = [ordered]@{}
Write-Output ('seat-memory: {0:n0} MB free; restart over {1} MB or growing over {2} MB/h' -f $free, $ThresholdMB, $GrowthMBPerHour)
foreach ($s in $seats) {
    $growth = ''
    $rate = $null
    $p = $previous["$($s.seat)"]
    if ($p -and $p.time) {
        $hours = ($time - ([datetime]$p.time).ToUniversalTime()).TotalHours
        if ($hours -gt 0.05) { $rate = ($s.mb - [double]$p.mb) / $hours; $growth = ('{0:+0;-0} MB/h' -f $rate) }
    }
    $why = @()
    if ($s.mb -gt $ThresholdMB) { $why += "over $ThresholdMB MB" }
    if ($null -ne $rate -and $rate -gt $GrowthMBPerHour) { $why += "growing over $GrowthMBPerHour MB/h" }
    $flag = if ($why.Count -gt 0) { $flagged++; "RESTART ($($why -join ', '))" } else { '' }
    Write-Output ('  mailbot.{0,-8} {1,6:n0} MB  {2,-12} {3}' -f $s.seat, $s.mb, $growth, $flag).TrimEnd()
    $state["$($s.seat)"] = [ordered]@{ mb = $s.mb; time = $time.ToString('o') }
}
if ($seats.Count -eq 0) { Write-Output '  no fleet seats running' }
try { $state | ConvertTo-Json | Set-Content -LiteralPath $StateFile -Encoding utf8 } catch { Write-Output "seat-memory: couldn't save $StateFile" }
if ($flagged -gt 0) { exit 1 }
exit 0
