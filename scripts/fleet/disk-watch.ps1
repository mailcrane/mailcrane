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
  because heavy.ps1 refused it or its process was lost, is reported on the next run with its reason, and
  another one is started.
- Each sweep it runs (-RunSweep) appends one row to .worktrees\disk-sweep-log.csv (#1952): started and
  ended (ISO UTC; started and freeBeforeGB are the sweep's own when it printed them, else the values
  queued; a `lost` row has only the queued ones), trigger (auto when this script started it, else manual),
  freeAfterGB, exit, reclaimedGB (from disk-sweep's total line, empty without one) and reason (the last non-empty
  line before disk-sweep's report-only block). A sweep whose process ended without a result gets a row with exit `lost`. Past 5 MB the file is
  renamed to disk-sweep-log.1.csv, replacing the old one. A row that can't be written (the file is open
  elsewhere) is a warning, never a failure.
- Under -CriticalGB (10): it also prints DISK CRITICAL. A script can't call Synapse, so the lead tells the
  maintainer with an urgent dev_notify_human and posts "FLEET: DISK CRITICAL" in alerts, which every seat
  hears (docs/fleet.md, #1333).

Exit codes: 0 enough space, 10 low (any of the above), anything else an error in this check.

For the tests: -FreeGB the free space to assume, -StateFile the state file, -CsvFile the sweep log, and $env:DISK_WATCH_SWEEP and
$env:DISK_WATCH_HEAVY scripts that stand in for disk-sweep.ps1 and heavy.ps1.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [double] $LowGB = 50,
    [double] $SweepGB = 30,
    [double] $CriticalGB = 10,
    [double] $FreeGB = -1,
    [string] $StateFile = '',
    # The sweep log (#1952). Default: disk-sweep-log.csv beside the state file, in .worktrees.
    [string] $CsvFile = '',
    # Run the sweep and record its result (this script starts it detached, as -Trigger auto).
    [switch] $RunSweep,
    [ValidateSet('auto', 'manual')]
    [string] $Trigger = 'manual'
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
if (-not $CsvFile) { $CsvFile = Join-Path (Split-Path $StateFile -Parent) 'disk-sweep-log.csv' }
$csvMaxBytes = 5MB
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

function Get-UtcStamp { [datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ') }
# The free GB on the drive, or -FreeGB when a test gives it; $null when it can't be read.
function Get-FreeGB {
    if ($FreeGB -ge 0) { return $FreeGB }
    $drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($main).Substring(0, 1)) -ErrorAction SilentlyContinue
    if (-not $drive) { return $null }
    return $drive.Free / 1GB
}
function Format-Number($Value) {
    if ($null -eq $Value -or "$Value" -eq '') { return '' }
    return ([double]$Value).ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
}
# The GB in disk-sweep's '  total   12.3 GB' line (in this machine's number format), or $null.
function Get-TotalGB($Lines) {
    $culture = [Globalization.CultureInfo]::CurrentCulture
    foreach ($line in @($Lines)) {
        if ("$line" -match '^\s*total\s+([\d.,\s ]+?)\s*GB') {
            $num = $Matches[1] -replace [regex]::Escape($culture.NumberFormat.NumberGroupSeparator), ''
            $value = 0.0
            if ([double]::TryParse($num, [Globalization.NumberStyles]::Float, $culture, [ref] $value)) { return $value }
            return $null
        }
    }
    return $null
}
# Appends one row to the sweep log (#1952), renaming it to .1.csv first past 5 MB. A failure (the file
# open elsewhere) is a warning: the log never changes what the sweep did or this script's exit code.
function Add-SweepRow([string] $Started, [string] $Ended, [string] $How, $FreeBefore, $FreeAfter, [string] $Exit, $Reclaimed, [string] $Reason) {
    $row = [pscustomobject][ordered]@{
        started = $Started; ended = $Ended; trigger = $How
        freeBeforeGB = Format-Number $FreeBefore; freeAfterGB = Format-Number $FreeAfter
        exit = $Exit; reclaimedGB = Format-Number $Reclaimed; reason = $Reason
    }
    try {
        $dir = Split-Path $CsvFile -Parent
        if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir -ErrorAction Stop | Out-Null }
        $file = Get-Item -LiteralPath $CsvFile -ErrorAction SilentlyContinue
        if ($file -and $file.Length -gt $csvMaxBytes) {
            $old = [IO.Path]::ChangeExtension($CsvFile, '.1.csv')
            Move-Item -LiteralPath $CsvFile -Destination $old -Force -ErrorAction Stop
        }
        $row | Export-Csv -LiteralPath $CsvFile -Append -NoTypeInformation -Encoding utf8 -ErrorAction Stop
    } catch {
        Write-Warning "disk-watch: couldn't add this sweep's row to $CsvFile`: $($_.Exception.Message)"
    }
}

if ($RunSweep) {
    # The sweep: heavy.ps1 waits for the slot, disk-sweep -Apply deletes; its result goes to the state and the log.
    $startedAt = Get-UtcStamp
    $freeBefore = Get-FreeGB
    # The sweep writes UTF-8 (a branch name in a "kept" line); decode it as that, then put the console back (#1968).
    $savedEncoding = $null
    try { $savedEncoding = [Console]::OutputEncoding } catch {}
    try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false } catch {}
    try {
        $out = & $ps -NoProfile -ExecutionPolicy Bypass -File $heavyScript $ps -NoProfile -ExecutionPolicy Bypass -File $sweepScript -Apply 2>&1 |
            ForEach-Object { "$_" }
        $code = $LASTEXITCODE
    } finally {
        if ($null -ne $savedEncoding) { try { [Console]::OutputEncoding = $savedEncoding } catch {} }
    }
    # The sweep's own start and free space, when it prints them: the lines above were queued before heavy.ps1
    # waited for the slot, which can take an hour. An older sweep or a fake without them keeps the queued values.
    foreach ($line in @($out)) {
        if ("$line" -match '^disk-sweep: started (\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ)\s*$') { $startedAt = $Matches[1] }
        elseif ("$line" -match '^disk-sweep: free before (\d+(?:\.\d+)?) GB\s*$') { $freeBefore = [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture) }
    }
    # The reason: the last non-empty line of the sweep's own report, before its report-only block.
    $body = @($out)
    $cut = [array]::IndexOf($body, 'Not touched (report only):')
    if ($cut -gt 0) { $body = $body[0..($cut - 1)] }
    $last = @($body | Where-Object { $_.Trim() }) | Select-Object -Last 1
    $endedAt = Get-UtcStamp
    $state = Read-State
    Set-Field $state 'lastExit' $code
    Set-Field $state 'lastLine' "$last"
    Set-Field $state 'lastEnded' $endedAt
    Set-Field $state 'staleAt' ''
    Save-State $state
    Add-SweepRow $startedAt $endedAt $Trigger $freeBefore (Get-FreeGB) "$code" (Get-TotalGB $out) "$last"
    exit 0
}

$measured = Get-FreeGB
if ($null -eq $measured) { Write-Output "disk-watch: couldn't read the free space on $main's drive."; exit 0 }
$FreeGB = $measured

# A sweep this script started whose process is gone without recording a result (killed, or the PC
# restarted) gets a 'lost' row, once (#1952). A reused PID still running isn't the sweep either.
if (Test-Path -LiteralPath $StateFile) {
    $state = Read-State
    if ($state.pid -and $state.started -and "$($state.lastExit)" -eq '') {
        # For the tests, only beside the fake sweep and heavy scripts: a script that runs between the first read and the check below, as the real sweep could.
        if ($env:DISK_WATCH_TEST_AFTER_FIRST_READ -and $env:DISK_WATCH_SWEEP -and $env:DISK_WATCH_HEAVY) { & $env:DISK_WATCH_TEST_AFTER_FIRST_READ }
        $ticks = Get-StartTicks ([int]$state.pid)
        $alive = $ticks -ne 0 -and ((-not $state.startTicks) -or ([math]::Abs($ticks - [long]$state.startTicks) -lt [TimeSpan]::TicksPerSecond * 5))
        # Read again right before writing: the sweep may have saved its result and exited since the first read (#1968).
        if (-not $alive) {
            $again = Read-State
            if ("$($again.lastExit)" -ne '') { $alive = $true }
            elseif ("$($again.pid)" -ne "$($state.pid)") { $alive = $true }   # another run owns the state now: its row isn't ours to write
            elseif ($again.started) { $state = $again }
        }
        if (-not $alive) {
            $reason = 'the sweep process ended without a result'
            $endedAt = Get-UtcStamp
            Add-SweepRow "$($state.started)" $endedAt 'auto' $state.freeBeforeGB $FreeGB 'lost' $null $reason
            Set-Field $state 'lastExit' 'lost'
            Set-Field $state 'lastLine' $reason
            Set-Field $state 'lastEnded' $endedAt
            Save-State $state
        }
    }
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
    # Hourly, so no sub-agent worktrees: they cost a gh call per branch (#1952).
    $dry = & $ps -NoProfile -ExecutionPolicy Bypass -File $sweepScript -SkipAgentWorktrees 2>$null
    $value = Get-TotalGB $dry
    if ($null -ne $value) {
        $stale = '{0:0.0}' -f $value
        Set-Field $state 'staleGB' $stale
        Set-Field $state 'staleAt' (Get-UtcStamp)
        Save-State $state
    }
}
Write-Output ('DISK LOW: {0:0.0} GB free (under {1} GB); a sweep would reclaim {2} GB.' -f $FreeGB, $LowGB, $stale)

if ($FreeGB -lt $SweepGB) {
    if ($pending) {
        Write-Output "DISK LOW: the sweep started at $($state.started) is still waiting or running (PID $($state.pid))."
    } else {
        if ($state.started -and "$($state.lastExit)" -ne '' -and "$($state.lastExit)" -ne '0') {
            Write-Output "DISK LOW: the last automatic sweep (ended $($state.lastEnded)) didn't run: $($state.lastLine)"
        }
        $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-RunSweep', '-Trigger', 'auto', '-StateFile', "`"$StateFile`"", '-CsvFile', "`"$CsvFile`"")
        # A test's assumed free space goes to the sweep too, for its row.
        if ($PSBoundParameters.ContainsKey('FreeGB')) { $argList += @('-FreeGB', $FreeGB.ToString([Globalization.CultureInfo]::InvariantCulture)) }
        $proc = Start-Process -FilePath $ps -ArgumentList $argList -WindowStyle Hidden -PassThru
        Set-Field $state 'pid' $proc.Id
        Set-Field $state 'startTicks' (Get-StartTicks $proc.Id)
        Set-Field $state 'started' (Get-UtcStamp)
        Set-Field $state 'freeBeforeGB' (Format-Number $FreeGB)
        Set-Field $state 'lastExit' ''
        Save-State $state
        Write-Output ('DISK LOW: under {0} GB, so disk-sweep -Apply was started through heavy.ps1 (PID {1}); it waits for the heavy-job slot.' -f $SweepGB, $proc.Id)
    }
}
if ($FreeGB -lt $CriticalGB) {
    Write-Output ('DISK CRITICAL: {0:0.0} GB free. Tell the maintainer now (dev_notify_human urgent), and pause big builds (post "FLEET: DISK CRITICAL" in alerts).' -f $FreeGB)
}
exit $LowExit
