<#
.SYNOPSIS
Checks the free space on the drive that holds .worktrees, and sweeps it by itself when it's low (#1067).

.DESCRIPTION
On 29 Nov the PC's disk fell to 0.6 GB free without anyone noticing: the under-50-GB sweep was a manual
step, and it was skipped. pr-sweep.ps1 runs this on every table sweep on this machine, as it runs the bus
check, so the check no longer depends on anyone remembering it.

- Under -LowGB (50): a DISK LOW line, with the free GB and the stale GB that disk-sweep.ps1's dry run
  would reclaim (its "total").
- Under -SweepGB (30): it also starts `heavy.ps1 … disk-sweep.ps1 -Apply` detached, so the sweep waits
  for the heavy-job slot and never deletes during a build. It doesn't start a second one while the first
  is still waiting or running (the PID in .worktrees/disk-watch.json). heavy.ps1 gives up after its usual
  wait when the slot stays busy; the next pr-sweep starts it again.
- Under -CriticalGB (10): it also prints DISK CRITICAL. A script can't call Synapse, so the lead tells the
  maintainer with an urgent dev_notify_human (docs/fleet.md).

Exit codes: 0 enough space, 1 low (any of the above).

For the tests: -FreeGB the free space to assume, -StateFile the state file, and $env:DISK_WATCH_SWEEP and
$env:DISK_WATCH_HEAVY scripts that stand in for disk-sweep.ps1 and heavy.ps1.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [double] $LowGB = 50,
    [double] $SweepGB = 30,
    [double] $CriticalGB = 10,
    [double] $FreeGB = -1,
    [string] $StateFile = ''
)
$ErrorActionPreference = 'Stop'

$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
# The main checkout's .worktrees, also when this runs from a seat's worktree inside it.
$common = "$(& git -C $root rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim()
$main = if ($common) { Split-Path $common -Parent } else { $root }
$worktrees = Join-Path $main '.worktrees'
if (-not $StateFile) { $StateFile = Join-Path $worktrees 'disk-watch.json' }
$sweepScript = if ($env:DISK_WATCH_SWEEP) { $env:DISK_WATCH_SWEEP } else { Join-Path $PSScriptRoot 'disk-sweep.ps1' }
$heavyScript = if ($env:DISK_WATCH_HEAVY) { $env:DISK_WATCH_HEAVY } else { Join-Path $PSScriptRoot 'heavy.ps1' }
$ps = (Get-Process -Id $PID).Path

if ($FreeGB -lt 0) {
    $drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($main).Substring(0, 1)) -ErrorAction SilentlyContinue
    if (-not $drive) { Write-Output "disk-watch: couldn't read the free space on $main's drive."; exit 0 }
    $FreeGB = $drive.Free / 1GB
}
if ($FreeGB -ge $LowGB) { exit 0 }

# What a sweep would reclaim: the dry run's "total" line.
$stale = '?'
$dry = & $ps -NoProfile -ExecutionPolicy Bypass -File $sweepScript 2>$null
foreach ($line in @($dry)) {
    if ("$line" -match '^\s*total\s+([\d.,]+)\s*GB') { $stale = ($Matches[1] -replace ',', ''); break }
}
Write-Output ('DISK LOW: {0:0.0} GB free (under {1} GB); a sweep would reclaim {2} GB.' -f $FreeGB, $LowGB, $stale)

if ($FreeGB -lt $SweepGB) {
    $state = $null
    if (Test-Path -LiteralPath $StateFile) { try { $state = Get-Content -Raw -LiteralPath $StateFile | ConvertFrom-Json } catch { $state = $null } }
    # The PID counts only while it's still the process this script started: Windows reuses PIDs.
    $running = $false
    if ($state -and $state.pid) {
        $p = Get-Process -Id ([int]$state.pid) -ErrorAction SilentlyContinue
        if ($p -and $state.startTicks) {
            try { $running = [math]::Abs($p.StartTime.ToUniversalTime().Ticks - [long]$state.startTicks) -lt [TimeSpan]::TicksPerSecond * 5 } catch { $running = $false }
        }
    }
    if ($running) {
        Write-Output "DISK LOW: the sweep started at $($state.started) is still waiting or running (PID $($state.pid))."
    } else {
        $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$heavyScript`"",
            $ps, '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$sweepScript`"", '-Apply')
        $proc = Start-Process -FilePath $ps -ArgumentList $argList -WindowStyle Hidden -PassThru
        $dir = Split-Path $StateFile -Parent
        if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
        $startTicks = try { $proc.StartTime.ToUniversalTime().Ticks } catch { 0 }
        [pscustomobject]@{ pid = $proc.Id; startTicks = $startTicks; started = [datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ') } |
            ConvertTo-Json | Set-Content -LiteralPath $StateFile -Encoding utf8
        Write-Output ('DISK LOW: under {0} GB, so disk-sweep -Apply was started through heavy.ps1 (PID {1}); it waits for the heavy-job slot.' -f $SweepGB, $proc.Id)
    }
}
if ($FreeGB -lt $CriticalGB) {
    Write-Output ('DISK CRITICAL: {0:0.0} GB free. Tell the maintainer now (dev_notify_human urgent), and pause big builds.' -f $FreeGB)
}
exit 1
