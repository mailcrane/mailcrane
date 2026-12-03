<#
.SYNOPSIS
Checks the free space on the drive that holds .worktrees, and sweeps it by itself when it's low (#1067).

.DESCRIPTION
On 29 Nov the PC's disk fell to 0.6 GB free without anyone noticing: the under-50-GB sweep was a manual
step, and it was skipped. pr-sweep.ps1 runs this on every table sweep on this machine, as it runs the bus
check, so the check no longer depends on anyone remembering it.

- Under -LowGB (50): a DISK LOW line, with the free GB and the stale GB that disk-sweep.ps1's dry run
  would reclaim (its "total"). The dry run sizes every target directory, so its figure is kept for an
  hour in the state file, and it isn't run while a sweep is pending.
- Under -SweepGB (30): it also starts a sweep, detached: this script again with -RunSweep, which runs
  `heavy.ps1 … disk-sweep.ps1 -Apply`, so it waits for the heavy-job slot and never deletes during a
  build, and records the sweep's exit code and last line in the state file. No second sweep starts while
  one is pending (its PID and start time; Windows reuses PIDs). A sweep that didn't run, for example
  because an idle Gradle daemon is a java process disk-sweep won't delete beside, is reported on the next
  run with its reason, and another one is started.
- Under -CriticalGB (10): it also prints DISK CRITICAL. A script can't call Synapse, so the lead tells the
  maintainer with an urgent dev_notify_human and posts "FLEET: DISK CRITICAL" in alerts, which every seat
  hears (docs/fleet.md, #1333).

Exit codes: 0 enough space, 10 low (any of the above), anything else an error in this check.

For the tests: -FreeGB the free space to assume, -StateFile the state file, and $env:DISK_WATCH_SWEEP and
$env:DISK_WATCH_HEAVY scripts that stand in for disk-sweep.ps1 and heavy.ps1.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [double] $LowGB = 50,
    [double] $SweepGB = 30,
    [double] $CriticalGB = 10,
    [double] $FreeGB = -1,
    [string] $StateFile = '',
    # Internal: run the sweep and record its result (started detached by this script).
    [switch] $RunSweep
)
# Not 'Stop': in Windows PowerShell 5.1 a native command's stderr line would end the script (disk-sweep.ps1
# has the same note). Failures are read from exit codes instead.
$ErrorActionPreference = 'Continue'
$LowExit = 10

$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
# The main checkout's .worktrees, also when this runs from a seat's worktree inside it.
$common = "$(& git -C $root rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim()
$main = if ($LASTEXITCODE -eq 0 -and $common) { Split-Path $common -Parent } else { $root }
$worktrees = Join-Path $main '.worktrees'
if (-not $StateFile) { $StateFile = Join-Path $worktrees 'disk-watch.json' }
$sweepScript = if ($env:DISK_WATCH_SWEEP) { $env:DISK_WATCH_SWEEP } else { Join-Path $PSScriptRoot 'disk-sweep.ps1' }
$heavyScript = if ($env:DISK_WATCH_HEAVY) { $env:DISK_WATCH_HEAVY } else { Join-Path $PSScriptRoot 'heavy.ps1' }
$ps = (Get-Process -Id $PID).Path

function Read-State {
    if (-not (Test-Path -LiteralPath $StateFile)) { return [pscustomobject]@{} }
    try { return (Get-Content -Raw -LiteralPath $StateFile | ConvertFrom-Json) } catch { return [pscustomobject]@{} }
}
function Save-State($State) {
    $dir = Split-Path $StateFile -Parent
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    $State | ConvertTo-Json | Set-Content -LiteralPath $StateFile -Encoding utf8
}
function Set-Field($State, [string] $Name, $Value) {
    if ($State.PSObject.Properties[$Name]) { $State.$Name = $Value } else { $State | Add-Member -NotePropertyName $Name -NotePropertyValue $Value }
}
function Get-StartTicks([int] $Id) {
    try { return (Get-Process -Id $Id -ErrorAction Stop).StartTime.ToUniversalTime().Ticks } catch { return 0 }
}

if ($RunSweep) {
    # The detached sweep: heavy.ps1 waits for the slot, disk-sweep -Apply deletes; its result goes to the state.
    $out = & $ps -NoProfile -ExecutionPolicy Bypass -File $heavyScript $ps -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Apply 2>&1 |
        ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $last = @($out | Where-Object { $_.Trim() }) | Select-Object -Last 1
    $state = Read-State
    Set-Field $state 'lastExit' $code
    Set-Field $state 'lastLine' "$last"
    Set-Field $state 'lastEnded' ([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ'))
    Set-Field $state 'staleAt' ''
    Save-State $state
    exit 0
}

if ($FreeGB -lt 0) {
    $drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($main).Substring(0, 1)) -ErrorAction SilentlyContinue
    if (-not $drive) { Write-Output "disk-watch: couldn't read the free space on $main's drive."; exit 0 }
    $FreeGB = $drive.Free / 1GB
}
if ($FreeGB -ge $LowGB) { exit 0 }

$state = Read-State
# A sweep is pending while its PID is alive and is still the process started (Windows reuses PIDs). When
# the start time couldn't be read, a live PID is enough, so sweeps don't stack up behind the mutex.
$pending = $false
if ($state.pid) {
    $ticks = Get-StartTicks ([int]$state.pid)
    if ($ticks -ne 0) {
        $pending = (-not $state.startTicks) -or ([math]::Abs($ticks - [long]$state.startTicks) -lt [TimeSpan]::TicksPerSecond * 5)
    }
}

# What a sweep would reclaim: the dry run's "total" line, kept for an hour; not measured while one runs.
$stale = '?'
$fresh = $false
if ($state.staleGB -and $state.staleAt) {
    try { $fresh = ([datetime]::UtcNow - [datetime]::Parse($state.staleAt).ToUniversalTime()).TotalMinutes -lt 60 } catch { $fresh = $false }
}
if ($fresh) {
    $stale = $state.staleGB
} elseif (-not $pending) {
    $dry = & $ps -NoProfile -ExecutionPolicy Bypass -File $sweepScript 2>$null
    $culture = [Globalization.CultureInfo]::CurrentCulture
    foreach ($line in @($dry)) {
        if ("$line" -match '^\s*total\s+([\d.,\s ]+?)\s*GB') {
            $num = $Matches[1] -replace [regex]::Escape($culture.NumberFormat.NumberGroupSeparator), ''
            $value = 0.0
            if ([double]::TryParse($num, [Globalization.NumberStyles]::Float, $culture, [ref] $value)) {
                $stale = '{0:0.0}' -f $value
                Set-Field $state 'staleGB' $stale
                Set-Field $state 'staleAt' ([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ'))
                Save-State $state
            }
            break
        }
    }
}
Write-Output ('DISK LOW: {0:0.0} GB free (under {1} GB); a sweep would reclaim {2} GB.' -f $FreeGB, $LowGB, $stale)

if ($FreeGB -lt $SweepGB) {
    if ($pending) {
        Write-Output "DISK LOW: the sweep started at $($state.started) is still waiting or running (PID $($state.pid))."
    } else {
        if ($state.started -and "$($state.lastExit)" -ne '' -and [int]$state.lastExit -ne 0) {
            Write-Output "DISK LOW: the last automatic sweep (ended $($state.lastEnded)) didn't run: $($state.lastLine)"
        }
        $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-RunSweep', '-StateFile', "`"$StateFile`"")
        $proc = Start-Process -FilePath $ps -ArgumentList $argList -WindowStyle Hidden -PassThru
        Set-Field $state 'pid' $proc.Id
        Set-Field $state 'startTicks' (Get-StartTicks $proc.Id)
        Set-Field $state 'started' ([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ'))
        Set-Field $state 'lastExit' ''
        Save-State $state
        Write-Output ('DISK LOW: under {0} GB, so disk-sweep -Apply was started through heavy.ps1 (PID {1}); it waits for the heavy-job slot.' -f $SweepGB, $proc.Id)
    }
}
if ($FreeGB -lt $CriticalGB) {
    Write-Output ('DISK CRITICAL: {0:0.0} GB free. Tell the maintainer now (dev_notify_human urgent), and pause big builds (post "FLEET: DISK CRITICAL" in alerts).' -f $FreeGB)
}
exit $LowExit
