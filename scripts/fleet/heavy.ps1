<#
.SYNOPSIS
Runs one heavy command (Gradle, or cargo build/test/clippy/xtask ci) at a time on this machine (#602, #649).

.DESCRIPTION
Takes the machine-wide named mutex Global\mailcrane-heavy-job, runs the command, and releases the mutex
when it ends, even on failure or Ctrl+C. A run whose process was killed leaves the mutex abandoned, which
the next run takes over.

Waiting never holds the mutex (#649):
- Before a Gradle command it waits until at least 4 GB of memory is free (MAILCRANE_HEAVY_MIN_FREE_MB
  changes the limit), saying every 30 s what uses the most, and only then takes the mutex. Once it holds
  the mutex it checks memory again; if another job took it meanwhile, it lets go and waits again.
- It waits at most 20 minutes in all (MAILCRANE_HEAVY_MAX_WAIT_SECONDS), for memory or for the mutex,
  then exits 3 with "busy, try later". It never waits forever.

The holder writes who it is to .worktrees/heavy.lock (pid, its parent, seat, command, since when). A run
that waits says who holds the mutex, and says so plainly when that holder looks stale.

A watchdog process stops the run if the process that started it dies (a seat stopped with TaskStop, a
closed terminal), so an orphan never keeps the mutex. That run exits 4.

After a Gradle command it runs `gradlew --stop`, so no daemon keeps its memory (docs/fleet.md rule 52).
For cargo commands it uses the fleet's shared compiler cache when sccache is installed and the seat
doesn't already have RUSTC_WRAPPER set (#531).

Two other ways to call it, instead of a command:
- heavy.ps1 -Cancel stops this seat's own running heavy job and frees the mutex. Use it, never TaskStop,
  to stop a heavy job (rule 83).
- heavy.ps1 -Release (the lead only) clears a stale holder: one whose process is gone, whose parent is
  gone, or that has held the mutex for longer than 3 hours (MAILCRANE_HEAVY_MAX_HOLD_MINUTES). It refuses
  to touch a holder that looks healthy.

The Synapse lock locks/heavy-job is still taken too, so other seats can see the queue (docs/fleet.md).
In a fleet seat, a PreToolUse hook (scripts/fleet/heavy-guard.ps1) refuses heavy commands that don't go
through this wrapper; it's best-effort, so the rule, not the hook, is what binds. scripts/fleet/heavy.sh
is the Git Bash twin and shares the same mutex.

Exit codes: the command's own; 2 for usage; 3 when it waited too long; 4 when its parent died.

.EXAMPLE
scripts/fleet/heavy.ps1 ./gradlew ktlintCheck

.EXAMPLE
scripts/fleet/heavy.ps1 cargo test -p mailcrane-store

.EXAMPLE
scripts/fleet/heavy.ps1 -Cancel
#>
# No param block: every argument is passed through as it is, so the wrapped command's own options
# (`-p`, `-Command`, `--release`) are never taken as this script's. Only a first argument of exactly
# -Cancel or -Release (and -Watch, used internally) is this script's own.
$ErrorActionPreference = 'Stop'
$Command = @($args)
if ($Command.Count -eq 0) {
    Write-Host 'usage: scripts/fleet/heavy.ps1 <command...> | -Cancel | -Release'
    exit 2
}

# Tests point these at their own mutex and lock file, so they never wait behind a real build.
$mutexName = if ($env:MAILCRANE_HEAVY_MUTEX) { $env:MAILCRANE_HEAVY_MUTEX } else { 'Global\mailcrane-heavy-job' }
function Get-LockPath {
    if ($env:MAILCRANE_HEAVY_LOCK_FILE) { return $env:MAILCRANE_HEAVY_LOCK_FILE }
    # The main checkout's .worktrees, also from a worktree: every seat reads the same file.
    $common = (& git rev-parse --path-format=absolute --git-common-dir 2>$null)
    if ($LASTEXITCODE -eq 0 -and $common) {
        $dir = Join-Path (Split-Path -Parent $common) '.worktrees'
    } else {
        $dir = Join-Path $env:LOCALAPPDATA 'mailcrane'
    }
    New-Item -ItemType Directory -Force $dir | Out-Null
    return (Join-Path $dir 'heavy.lock')
}
$lockPath = Get-LockPath

function Get-Seat {
    if ($env:DEV_SYNC_SEAT) { return $env:DEV_SYNC_SEAT }
    return (Split-Path -Leaf (Get-Location))
}

# A process by id, but only if it's the same process that was recorded (ids get reused).
function Test-Alive([int] $Id, [long] $StartTicks) {
    if ($Id -le 0) { return $false }
    $p = Get-Process -Id $Id -ErrorAction SilentlyContinue
    if (-not $p) { return $false }
    if ($StartTicks -le 0) { return $true }
    try { return ($p.StartTime.ToUniversalTime().Ticks -eq $StartTicks) } catch { return $true }
}

function Get-StartTicks([int] $Id) {
    $p = Get-Process -Id $Id -ErrorAction SilentlyContinue
    if (-not $p) { return 0 }
    try { return $p.StartTime.ToUniversalTime().Ticks } catch { return 0 }
}

function Read-Holder {
    if (-not (Test-Path -LiteralPath $lockPath)) { return $null }
    try { return (Get-Content -Raw -LiteralPath $lockPath | ConvertFrom-Json) } catch { return $null }
}

# What's wrong with a recorded holder, or $null if it looks healthy.
function Get-Staleness($Holder) {
    if (-not $Holder) { return $null }
    if (-not (Test-Alive ([int]$Holder.pid) ([long]$Holder.pidStart))) { return 'its process is gone' }
    if (-not (Test-Alive ([int]$Holder.parentPid) ([long]$Holder.parentStart))) { return 'its parent process is gone' }
    $maxHold = if ($env:MAILCRANE_HEAVY_MAX_HOLD_MINUTES) { [int]$env:MAILCRANE_HEAVY_MAX_HOLD_MINUTES } else { 180 }
    $since = [DateTime]::Parse($Holder.since).ToUniversalTime()
    if (([DateTime]::UtcNow - $since).TotalMinutes -gt $maxHold) { return "it has held the mutex for over $maxHold minutes" }
    return $null
}

function Format-Holder($Holder) {
    if (-not $Holder) { return 'another run' }
    $since = ([DateTime]::Parse($Holder.since)).ToLocalTime().ToString('HH:mm:ss')
    return "$($Holder.seat) (pid $($Holder.pid)) running $($Holder.command) since $since"
}

function Stop-Tree([int] $Id) {
    # taskkill /T stops the whole tree: the wrapper and the build it started.
    & taskkill.exe /T /F /PID $Id 2>&1 | Out-Null
}

# --- heavy.ps1 -Watch <pid> <start> <parentPid> <parentStart>: the watchdog (internal) ---
if ($Command[0] -eq '-Watch') {
    $runPid, $runStart, $parentPid, $parentStart = [int]$Command[1], [long]$Command[2], [int]$Command[3], [long]$Command[4]
    $poll = if ($env:MAILCRANE_HEAVY_WATCH_SECONDS) { [double]$env:MAILCRANE_HEAVY_WATCH_SECONDS } else { 2 }
    while (Test-Alive $runPid $runStart) {
        if (-not (Test-Alive $parentPid $parentStart)) {
            # The lock file first: this watchdog is in the run's process tree, so stopping the tree
            # stops it too.
            $h = Read-Holder
            if ($h -and [int]$h.pid -eq $runPid) { Remove-Item -Force -LiteralPath $lockPath -ErrorAction SilentlyContinue }
            Write-Host "heavy: the process that started run $runPid is gone; stopping it so it frees the mutex."
            Stop-Tree $runPid
            exit 4
        }
        Start-Sleep -Milliseconds ([int]($poll * 1000))
    }
    exit 0
}

# --- heavy.ps1 -Cancel: stop this seat's own job ---
if ($Command[0] -eq '-Cancel') {
    $h = Read-Holder
    $seat = Get-Seat
    if (-not $h -or -not (Test-Alive ([int]$h.pid) ([long]$h.pidStart))) {
        Write-Host 'heavy: no heavy job is running.'
        exit 1
    }
    if ($h.seat -ne $seat) {
        Write-Host "heavy: the running job is $(Format-Holder $h), not $seat's; -Cancel stops only your own."
        exit 1
    }
    Stop-Tree ([int]$h.pid)
    Remove-Item -Force -LiteralPath $lockPath -ErrorAction SilentlyContinue
    Write-Host "heavy: cancelled $(Format-Holder $h); the mutex is free."
    exit 0
}

# --- heavy.ps1 -Release: the lead clears a stale holder ---
if ($Command[0] -eq '-Release') {
    if ($env:DEV_SYNC_SEAT -and $env:DEV_SYNC_SEAT -notmatch '(^|\.)lead$') {
        Write-Host 'heavy: -Release is for the lead; use -Cancel to stop your own job.'
        exit 1
    }
    $h = Read-Holder
    if (-not $h) {
        Write-Host 'heavy: no holder is recorded.'
        exit 0
    }
    $why = Get-Staleness $h
    if (-not $why) {
        Write-Host "heavy: $(Format-Holder $h) looks healthy; not touching it."
        exit 1
    }
    if (Test-Alive ([int]$h.pid) ([long]$h.pidStart)) { Stop-Tree ([int]$h.pid) }
    Remove-Item -Force -LiteralPath $lockPath -ErrorAction SilentlyContinue
    Write-Host "heavy: released $(Format-Holder $h): $why."
    exit 0
}

# --- A command to run ---
$exe = $Command[0]
$arguments = @($Command | Select-Object -Skip 1)
$isGradle = [bool]($Command | Where-Object { $_ -match 'gradlew' })
$isCargo = $exe -match '(^|[\\/])cargo(\.exe)?$'
$minFree = if ($env:MAILCRANE_HEAVY_MIN_FREE_MB) { [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB } else { 4096 }
$memoryPoll = if ($env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS) { [double]$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS } else { 30 }
$mutexPoll = if ($env:MAILCRANE_HEAVY_POLL_SECONDS) { [double]$env:MAILCRANE_HEAVY_POLL_SECONDS } else { 15 }
$maxWait = if ($env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS) { [double]$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS } else { 1200 }
$deadline = [DateTime]::UtcNow.AddSeconds($maxWait)

# Free memory in MB. Tests point MAILCRANE_HEAVY_FREE_MB_FILE at a file holding a number instead.
function Get-FreeMB {
    if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) {
        return [int](Get-Content -Raw $env:MAILCRANE_HEAVY_FREE_MB_FILE).Trim()
    }
    $os = Get-CimInstance Win32_OperatingSystem
    return [int]($os.FreePhysicalMemory / 1024)
}

function Exit-Busy([string] $Why) {
    Write-Host "heavy: busy: $Why; waited $([int]$maxWait) s, try later."
    exit 3
}

# Waits, without the mutex, until enough memory is free for a Gradle build.
function Wait-ForMemory {
    while ($true) {
        $free = Get-FreeMB
        if ($free -ge $minFree) { return }
        if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy "memory ($free MB free, Gradle needs $minFree MB)" }
        Write-Host "heavy: waiting for memory: $free MB free, Gradle needs $minFree MB. Using the most:"
        Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 5 | ForEach-Object {
            Write-Host ("heavy:   {0,-24} {1,6} MB (pid {2})" -f $_.ProcessName, [int]($_.WorkingSet64 / 1MB), $_.Id)
        }
        Start-Sleep -Milliseconds ([int]($memoryPoll * 1000))
    }
}

if ($isCargo -and -not $env:RUSTC_WRAPPER -and (Get-Command sccache -ErrorAction SilentlyContinue)) {
    # The main checkout, also from a worktree: the cache is shared by every seat.
    $common = (& git rev-parse --path-format=absolute --git-common-dir 2>$null)
    if ($LASTEXITCODE -eq 0 -and $common) {
        $env:RUSTC_WRAPPER = 'sccache'
        $env:SCCACHE_DIR = Join-Path (Split-Path -Parent $common) '.worktrees\sccache'
        $env:SCCACHE_CACHE_SIZE = '10G'
    }
}

# The watchdog: a separate process, so it outlives a hung or orphaned run and stops it if our parent
# dies (#649). It exits by itself when this run ends.
$myStart = Get-StartTicks $PID
$parentPid = [int](Get-CimInstance Win32_Process -Filter "ProcessId = $PID").ParentProcessId
$parentStart = Get-StartTicks $parentPid
$self = $MyInvocation.MyCommand.Path
Start-Process powershell.exe -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$self`"", '-Watch', "$PID", "$myStart", "$parentPid", "$parentStart"
) | Out-Null

$mutex = [System.Threading.Mutex]::new($false, $mutexName)
$held = $false
$code = 1
try {
    while (-not $held) {
        if ($isGradle) { Wait-ForMemory }
        $reported = $null
        while (-not $held) {
            try {
                $held = $mutex.WaitOne([TimeSpan]::FromSeconds($mutexPoll))
            } catch [System.Threading.AbandonedMutexException] {
                # Its holder was killed: the mutex is ours now, and nothing is left stale.
                $held = $true
            }
            if ($held) { break }
            $h = Read-Holder
            if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy (Format-Holder $h) }
            $line = "heavy: waiting for $(Format-Holder $h)"
            $stale = Get-Staleness $h
            if ($stale) { $line += " (looks stale: $stale; the lead can run heavy.ps1 -Release)" }
            if ($line -ne $reported) { Write-Host $line; $reported = $line }
        }
        # Checked again while holding the mutex: another job may have taken the memory meanwhile.
        if ($isGradle -and (Get-FreeMB) -lt $minFree) {
            $mutex.ReleaseMutex()
            $held = $false
            Write-Host 'heavy: memory dropped before starting; letting go and waiting again.'
        }
    }
    $label = ($Command -join ' ')
    if ($label.Length -gt 120) { $label = $label.Substring(0, 120) + '...' }
    [pscustomobject]@{
        pid = $PID; pidStart = $myStart; parentPid = $parentPid; parentStart = $parentStart
        seat = Get-Seat; command = $label; since = [DateTime]::UtcNow.ToString('o')
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $lockPath

    & $exe @arguments
    $code = $LASTEXITCODE
    if ($null -eq $code) { $code = 0 }

    if ($isGradle) {
        # Daemons keep their memory after the build (rule 52): stop them before letting go.
        $gradlew = $Command | Where-Object { $_ -match 'gradlew' } | Select-Object -First 1
        & $gradlew --stop | Out-Null
    }
} finally {
    if ($held) {
        $h = Read-Holder
        if ($h -and [int]$h.pid -eq $PID) { Remove-Item -Force -LiteralPath $lockPath -ErrorAction SilentlyContinue }
        $mutex.ReleaseMutex()
    }
    $mutex.Dispose()
}
exit $code
