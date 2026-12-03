<#
.SYNOPSIS
Runs one heavy command (Gradle, or cargo build/test/clippy/xtask ci) at a time on this machine (#602, #649).

.DESCRIPTION
Takes the machine-wide named mutex Global\mailcrane-heavy-job, runs the command, and releases the mutex
when it ends, even on failure or Ctrl+C. A run whose process was killed leaves the mutex abandoned, which
the next run takes over.

The work always runs in its own powershell.exe, a child of whatever called this script (the PowerShell
tool's shell, Git Bash, a terminal). So the run is never a long-lived shell, and its watchdog can always
stop it, and everything it started, as one tree (#649).

Waiting never holds the mutex (#649):
- Before a Gradle command it waits until at least 5.5 GB of memory is available (MAILCRANE_HEAVY_MIN_FREE_MB
  changes the limit), and before any other heavy command until at least 1.5 GB is
  (MAILCRANE_HEAVY_MIN_FREE_MB_OTHER), saying every 30 s what uses the most, and only then takes the mutex.
  Once it holds the mutex it checks memory again; if another job took it meanwhile, it lets go and waits
  again. "Available" counts the standby cache, which Windows hands back at once, as the memory that's
  really usable; "free" alone left out 1.5 GB or more and refused builds that fit (#763).
- It waits at most 9 minutes in all (MAILCRANE_HEAVY_MAX_WAIT_SECONDS), for memory or for the mutex,
  then exits 3 with "busy, try later". It never waits forever: if available memory is more than 1 GB
  below the gate when it starts, it exits 3 at once, since a wait would rarely end in a build (#809), and it ends before a seat's harness would
  move it to the background at 10 minutes, where it invites TaskStop.

The holder writes who it is to %LOCALAPPDATA%\mailcrane\heavy.lock, machine-wide like the mutex (pid,
its parent, seat, command, since when). A run that waits names the holder, and says so plainly when the
holder looks stale.

A watchdog process watches each run. If the process that started the run dies (a seat stopped with
TaskStop, a closed terminal), it stops the run and everything the run started. If the run itself is
killed, it stops what the run had started: on Windows, cargo, rustc and Gradle don't die with their
parent. So no orphan keeps the mutex, and no orphaned build keeps running beside the next one.

After a Gradle command it runs `gradlew --stop`, so no daemon keeps its memory (docs/fleet.md rule 52).
For cargo commands it uses the fleet's shared compiler cache when sccache is installed and the seat
doesn't already have RUSTC_WRAPPER set (#531).

Two other ways to call it, instead of a command:
- heavy.ps1 -Cancel stops this seat's own running heavy job (and, for Gradle, its daemons) and frees the
  mutex. Use it, never TaskStop, to stop a heavy job (rule 83).
- heavy.ps1 -Release (the lead only) clears a stale holder: one whose process is gone, whose parent is
  gone, or that has held the mutex for longer than 3 hours (MAILCRANE_HEAVY_MAX_HOLD_MINUTES). It refuses
  to touch a holder that looks healthy, or a process it can't prove is the recorded one.

- Under 10 GB free on the repository's drive it refuses at once with exit 3, "disk: X GB free, run
  disk-sweep" (#1067; MAILCRANE_HEAVY_MIN_DISK_GB changes the limit). disk-sweep.ps1 itself is never refused.

Its mutex is the only heavy-job queue: seats no longer take the Synapse lock locks/heavy-job (docs/fleet.md
rule 11). The command it runs sees MAILCRANE_HEAVY=1, so a script such as disk-sweep.ps1 -Apply can check
it's inside the mutex (#721).
In a fleet seat, a PreToolUse hook (scripts/fleet/heavy-guard.ps1) refuses heavy commands that don't go
through this wrapper; it's best-effort, so the rule, not the hook, is what binds. scripts/fleet/heavy.sh
is the Git Bash twin and shares the same mutex.

Exit codes: the command's own; 2 for usage; 3 when it waited too long. A run stopped by its watchdog or
by -Cancel ends with a forced exit code.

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
$self = $MyInvocation.MyCommand.Path

# Tests point these at their own mutex and lock file, so they never wait behind a real build.
$mutexName = if ($env:MAILCRANE_HEAVY_MUTEX) { $env:MAILCRANE_HEAVY_MUTEX } else { 'Global\mailcrane-heavy-job' }
function Get-LockPath {
    if ($env:MAILCRANE_HEAVY_LOCK_FILE) { return $env:MAILCRANE_HEAVY_LOCK_FILE }
    # Machine-wide, like the mutex: a run from any clone or worktree is seen by every seat.
    $dir = Join-Path $env:LOCALAPPDATA 'mailcrane'
    New-Item -ItemType Directory -Force $dir | Out-Null
    return (Join-Path $dir 'heavy.lock')
}
$lockPath = Get-LockPath

function Get-Seat {
    if ($env:DEV_SYNC_SEAT) { return $env:DEV_SYNC_SEAT }
    return (Split-Path -Leaf (Get-Location))
}

# The worktree a run belongs to (#1234): dev1's sub-agents share its seat name, so -Cancel also needs
# the folder to tell them apart. The git top level, else the current folder.
function Get-WorkDir {
    # Under 'Stop', PowerShell 5.1 turns git's stderr outside a repository into an error: not here.
    $top = $null
    try {
        $ErrorActionPreference = 'Continue'
        $top = & git rev-parse --show-toplevel 2>$null
        if ($LASTEXITCODE -ne 0) { $top = $null }
    } catch { $top = $null }
    $dir = if ($top) { "$top" } else { (Get-Location).Path }
    return ([IO.Path]::GetFullPath($dir.Replace('/', '\'))).TrimEnd('\')
}

function Get-StartTicks([int] $Id) {
    $p = Get-Process -Id $Id -ErrorAction SilentlyContinue
    if (-not $p) { return [long]0 }
    try { return [long]$p.StartTime.ToUniversalTime().Ticks } catch { return [long]0 }
}

# Two start times of the same process: WMI gives microseconds, Process.StartTime 100 ns ticks, so they
# differ by a few ticks. Within 1 ms counts as the same; a reused id starts much later.
function Test-SameStart([long] $A, [long] $B) { return ([Math]::Abs($A - $B) -lt 10000) }

# Whether the process with this id is the one that was recorded (ids get reused). With an unknown start
# time (0) it can only be "maybe": callers that would kill it pass -Sure, and then get $false.
function Test-Alive([int] $Id, [long] $StartTicks, [switch] $Sure) {
    if ($Id -le 0) { return $false }
    if (-not (Get-Process -Id $Id -ErrorAction SilentlyContinue)) { return $false }
    if ($StartTicks -le 0) { return (-not $Sure) }
    return (Test-SameStart (Get-StartTicks $Id) $StartTicks)
}

function Read-Holder {
    if (-not (Test-Path -LiteralPath $lockPath)) { return $null }
    try { return (Get-Content -Raw -LiteralPath $lockPath | ConvertFrom-Json) } catch { return $null }
}

# Removes the lock file only if it still names this exact run, never a newer holder's record.
function Remove-LockIfOurs([int] $Id, [long] $StartTicks) {
    $h = Read-Holder
    if ($h -and [int]$h.pid -eq $Id -and [long]$h.pidStart -eq $StartTicks) {
        Remove-Item -Force -LiteralPath $lockPath -ErrorAction SilentlyContinue
    }
}

function Get-SinceUtc($Holder) {
    # Stored as ticks, so reading it back never depends on the culture.
    return [DateTime]::new([long]$Holder.sinceTicks, [DateTimeKind]::Utc)
}

# What's wrong with a recorded holder, or $null if it looks healthy.
function Get-Staleness($Holder) {
    if (-not $Holder) { return $null }
    if (-not (Test-Alive ([int]$Holder.pid) ([long]$Holder.pidStart))) { return 'its process is gone' }
    if (-not (Test-Alive ([int]$Holder.parentPid) ([long]$Holder.parentStart))) { return 'its parent process is gone' }
    $maxHold = if ($env:MAILCRANE_HEAVY_MAX_HOLD_MINUTES) { [int]$env:MAILCRANE_HEAVY_MAX_HOLD_MINUTES } else { 180 }
    if (([DateTime]::UtcNow - (Get-SinceUtc $Holder)).TotalMinutes -gt $maxHold) { return "it has held the mutex for over $maxHold minutes" }
    return $null
}

function Format-Holder($Holder) {
    if (-not $Holder) { return 'another run' }
    $since = (Get-SinceUtc $Holder).ToLocalTime().ToString('HH:mm:ss')
    return "$($Holder.seat) (pid $($Holder.pid)) running $($Holder.command) since $since"
}

# Stops a process and everything under it. Returns whether it's gone afterwards.
function Stop-Tree([int] $Id) {
    $ErrorActionPreference = 'Continue'
    & taskkill.exe /T /F /PID $Id 2>&1 | Out-Null
    for ($i = 0; $i -lt 10 -and (Get-Process -Id $Id -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 200 }
    return (-not (Get-Process -Id $Id -ErrorAction SilentlyContinue))
}

# The direct children of a process, with their start times.
function Get-Children([int] $Id) {
    @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $Id" -ErrorAction SilentlyContinue | ForEach-Object {
            [pscustomobject]@{ Id = [int]$_.ProcessId; Start = [long]$_.CreationDate.ToUniversalTime().Ticks }
        })
}

# Runs `gradlew --stop` for a recorded Gradle run, so its daemons let go of their memory (rule 52).
function Stop-GradleDaemons($Holder) {
    if (-not $Holder -or -not $Holder.gradlew) { return }
    $ErrorActionPreference = 'Continue'
    & $Holder.gradlew --stop 2>&1 | Out-Null
}

# --- heavy.ps1 -Watch <pid> <start> <parentPid> <parentStart> <callerPid> <callerStart>: the watchdog ---
# The run's parent is the copy of heavy.ps1 that relaunched it; the caller is whoever started that copy
# (the PowerShell tool's shell, Git Bash, a terminal). Either one dying stops the run.
if ($Command[0] -eq '-Watch') {
    $runPid, $runStart, $parentPid, $parentStart = [int]$Command[1], [long]$Command[2], [int]$Command[3], [long]$Command[4]
    $callerPid, $callerStart = [int]$Command[5], [long]$Command[6]
    $poll = if ($env:MAILCRANE_HEAVY_WATCH_SECONDS) { [double]$env:MAILCRANE_HEAVY_WATCH_SECONDS } else { 2 }
    $children = @()
    while (Test-Alive $runPid $runStart -Sure) {
        if (-not (Test-Alive $parentPid $parentStart -Sure) -or
            ($callerPid -gt 0 -and -not (Test-Alive $callerPid $callerStart -Sure))) {
            # The lock file first: this watchdog is in the run's tree, so stopping the tree stops it too.
            $h = Read-Holder
            Remove-LockIfOurs $runPid $runStart
            Write-Host "heavy: the process that started run $runPid is gone; stopping the run so it frees the mutex."
            if ($h -and [int]$h.pid -eq $runPid) { Stop-GradleDaemons $h }
            Stop-Tree $runPid | Out-Null
            exit 0
        }
        # Remembered while the run is alive: once it's gone, its children can't be found by parent.
        # This watchdog is one of them, and the first: stopping its own tree would end it before it
        # reached the build.
        $children = @(Get-Children $runPid | Where-Object { $_.Id -ne $PID })
        Start-Sleep -Milliseconds ([int]($poll * 1000))
    }
    # The run itself was killed: stop what it had started, which Windows leaves running.
    foreach ($c in $children) {
        if (Test-SameStart (Get-StartTicks $c.Id) $c.Start) { Stop-Tree $c.Id | Out-Null }
    }
    Remove-LockIfOurs $runPid $runStart
    exit 0
}

# --- heavy.ps1 -Cancel: stop this seat's own job ---
if ($Command[0] -eq '-Cancel') {
    $h = Read-Holder
    $seat = Get-Seat
    if (-not $h -or -not (Test-Alive ([int]$h.pid) ([long]$h.pidStart) -Sure)) {
        Write-Host 'heavy: no heavy job is running.'
        exit 1
    }
    if ($h.seat -ne $seat) {
        Write-Host "heavy: the running job is $(Format-Holder $h), not $seat's; -Cancel stops only your own."
        exit 1
    }
    # Same seat, other worktree: a sibling sub-agent's job (or dev1's own). A record from before #1234 has
    # no folder, and the seat alone decides, as before.
    $mine = Get-WorkDir
    if ($h.dir -and $h.dir -ne $mine) {
        Write-Host "heavy: the running job is $(Format-Holder $h) in $($h.dir), not in $mine; -Cancel stops only your own."
        exit 1
    }
    if (-not (Stop-Tree ([int]$h.pid))) {
        Write-Host "heavy: couldn't stop $(Format-Holder $h); nothing changed."
        exit 1
    }
    Stop-GradleDaemons $h
    Remove-LockIfOurs ([int]$h.pid) ([long]$h.pidStart)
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
    $holderPid = [int]$h.pid
    if (Test-Alive $holderPid ([long]$h.pidStart) -Sure) {
        if (-not (Stop-Tree $holderPid)) {
            Write-Host "heavy: couldn't stop $(Format-Holder $h); nothing changed."
            exit 1
        }
        Stop-GradleDaemons $h
    } elseif ((Get-Process -Id $holderPid -ErrorAction SilentlyContinue) -and [long]$h.pidStart -le 0) {
        # A live process with that id that can't be proved to be the recorded one: never kill it.
        Write-Host "heavy: can't tell whether pid $holderPid is still the recorded holder; not touching it."
        exit 1
    }
    Remove-LockIfOurs $holderPid ([long]$h.pidStart)
    Write-Host "heavy: released $(Format-Holder $h): $why."
    exit 0
}

# --- A command. First, unless this is already the child: relaunch in a child powershell.exe ---
$myParent = [int](Get-CimInstance Win32_Process -Filter "ProcessId = $PID").ParentProcessId
if ($env:MAILCRANE_HEAVY_PARENT -ne "$myParent") {
    # The child checks the marker against its own parent's id, so a value inherited from anywhere else
    # never makes a shell skip the relaunch.
    $env:MAILCRANE_HEAVY_PARENT = "$PID"
    $ErrorActionPreference = 'Continue'
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $self @Command
    $code = $LASTEXITCODE
    Remove-Item Env:\MAILCRANE_HEAVY_PARENT -ErrorAction SilentlyContinue
    exit $code
}
# The wrapped command must not inherit the marker.
Remove-Item Env:\MAILCRANE_HEAVY_PARENT -ErrorAction SilentlyContinue

$exe = $Command[0]
$arguments = @($Command | Select-Object -Skip 1)
$gradlewArg = $Command | Where-Object { $_ -match 'gradlew' } | Select-Object -First 1
$isGradle = [bool]$gradlewArg
$isCargo = $exe -match '(^|[\\/])cargo(\.exe)?$'
# Available memory each kind of command waits for (#763).
# A Gradle run takes about 3 GB of available memory, and the seat harness's low-memory guard kills idle
# waiters at about 2.4 GB available, so Gradle starts only with room above that (the coach's measurements,
# 22:58). Both are parameters, to lower with data.
$DefaultMinGradleMB = 5632   # 5.5 GB
$DefaultMinOtherMB = 1536    # 1.5 GB
# More than this below its gate at the start, a job doesn't wait at all (#809): the memory rarely comes
# back within the 9 minutes, and the wait only delayed the push that lets CI build it.
$FailFastMarginMB = 1024
$minGradle = if ($env:MAILCRANE_HEAVY_MIN_FREE_MB) { [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB } else { $DefaultMinGradleMB }
$minOther = if ($env:MAILCRANE_HEAVY_MIN_FREE_MB_OTHER) { [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB_OTHER } else { $DefaultMinOtherMB }
$minFree = if ($isGradle) { $minGradle } else { $minOther }
$needs = if ($isGradle) { 'Gradle needs' } else { 'the floor is' }
$memoryPoll = if ($env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS) { [double]$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS } else { 30 }
$mutexPoll = if ($env:MAILCRANE_HEAVY_POLL_SECONDS) { [double]$env:MAILCRANE_HEAVY_POLL_SECONDS } else { 15 }
# 540 s: under the 600 s after which a seat's harness moves a command to the background, where it
# invites TaskStop (how today's orphan started).
$maxWait = if ($env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS) { [double]$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS } else { 540 }
$deadline = [DateTime]::UtcNow.AddSeconds($maxWait)

# Disk (#1067): under 10 GB free on the repository's drive, a heavy job is refused at once (exit 3), as
# a build there would fail half-way with "no space left" (three low-disk incidents by 29 Nov). The sweep
# itself (disk-sweep.ps1) is never refused: it's what frees the space. MAILCRANE_HEAVY_MIN_DISK_GB changes
# the limit; tests set MAILCRANE_HEAVY_FREE_DISK_GB to the free space to assume.
$minDiskGB = if ($env:MAILCRANE_HEAVY_MIN_DISK_GB) { [double]$env:MAILCRANE_HEAVY_MIN_DISK_GB } else { 10 }
# Only a command that runs disk-sweep.ps1 itself as its -File script is exempt, not one that merely names it.
$fileAt = -1
for ($i = 0; $i -lt $Command.Count; $i++) { if ($Command[$i] -ieq '-File') { $fileAt = $i; break } }
$isSweep = $fileAt -ge 0 -and $fileAt + 1 -lt $Command.Count -and $Command[$fileAt + 1] -match 'disk-sweep\.ps1$'
if (-not $isSweep) {
    $diskGB = if ($env:MAILCRANE_HEAVY_FREE_DISK_GB) { [double]$env:MAILCRANE_HEAVY_FREE_DISK_GB } else {
        $drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($PSScriptRoot).Substring(0, 1)) -ErrorAction SilentlyContinue
        if ($drive) { $drive.Free / 1GB } else { -1 }
    }
    if ($diskGB -ge 0 -and $diskGB -lt $minDiskGB) {
        Write-Host ("heavy: disk: {0:N1} GB free (under {1} GB), run disk-sweep: heavy.ps1 powershell -NoProfile -File scripts/fleet/disk-sweep.ps1 -Apply" -f $diskGB, $minDiskGB)
        exit 3
    }
}

# Available memory in MB: free plus the standby cache Windows reclaims at once (#763). Tests point
# MAILCRANE_HEAVY_FREE_MB_FILE at a file holding a number instead.
function Get-FreeMB {
    if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) {
        return [int](Get-Content -Raw $env:MAILCRANE_HEAVY_FREE_MB_FILE).Trim()
    }
    $perf = Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory -ErrorAction SilentlyContinue
    if ($perf) { return [int]$perf.AvailableMBytes }
    $os = Get-CimInstance Win32_OperatingSystem
    return [int]($os.FreePhysicalMemory / 1024)
}

# Free memory alone (without the standby cache), only for the messages: the coach compares both (#763).
function Get-StrictFreeMB {
    if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) { return (Get-FreeMB) }
    return [int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1024)
}

function Exit-Busy([string] $Why) {
    Write-Host "heavy: busy: $Why; waited $([int]$maxWait) s, try later."
    exit 3
}

# Waits, without the mutex, until enough memory is free for a Gradle build.
# Records a refusal for the coach (#809): time, seat, command class, available and needed MB.
function Write-Refusal([int] $Available) {
    try {
        # Tests point MAILCRANE_HEAVY_REFUSALS_FILE elsewhere, so they don't count.
        $file = $env:MAILCRANE_HEAVY_REFUSALS_FILE
        if (-not $file) {
            $dir = Join-Path $env:LOCALAPPDATA 'mailcrane'
            New-Item -ItemType Directory -Force $dir | Out-Null
            $file = Join-Path $dir 'heavy-refusals.csv'
        }
        $kind = if ($isGradle) { 'gradle' } else { 'other' }
        $seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { 'unknown' }
        "$([DateTime]::UtcNow.ToString('o')),$seat,$kind,$Available,$minFree" | Add-Content -LiteralPath $file
    } catch {}
}

function Wait-ForMemory {
    # Far below the gate at the start: refuse at once instead of waiting it out (#809).
    $first = Get-FreeMB
    if ($first -lt $minFree - $FailFastMarginMB) {
        Write-Refusal $first
        Write-Host ("heavy: not enough memory for a local build ({0:N1} GB available, needs {1:N1}): push and let CI compile (rule 99)." -f ($first / 1024), ($minFree / 1024))
        exit 3
    }
    while ($true) {
        $free = Get-FreeMB
        if ($free -ge $minFree) { return }
        if ([DateTime]::UtcNow -ge $deadline) { Write-Refusal $free; Exit-Busy "memory ($free MB available, $needs $minFree MB)" }
        Write-Host "heavy: waiting for memory: $free MB available ($(Get-StrictFreeMB) MB free), $needs $minFree MB. Using the most:"
        Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 5 | ForEach-Object {
            Write-Host ("heavy:   {0,-24} {1,6} MB (pid {2})" -f $_.ProcessName, [int]($_.WorkingSet64 / 1MB), $_.Id)
        }
        Start-Sleep -Milliseconds ([int]($memoryPoll * 1000))
    }
}

if ($isCargo -and -not $env:RUSTC_WRAPPER -and (Get-Command sccache -ErrorAction SilentlyContinue)) {
    # The main checkout, also from a worktree: the cache is shared by every seat. Outside a repository
    # git writes to stderr, which must not stop the run.
    $ErrorActionPreference = 'Continue'
    $common = (& git rev-parse --path-format=absolute --git-common-dir 2>$null)
    $gitOk = $LASTEXITCODE -eq 0
    $ErrorActionPreference = 'Stop'
    if ($gitOk -and $common) {
        $env:RUSTC_WRAPPER = 'sccache'
        $env:SCCACHE_DIR = Join-Path (Split-Path -Parent $common) '.worktrees\sccache'
        $env:SCCACHE_CACHE_SIZE = '10G'
    }
}

# The watchdog: a separate process, so it outlives a hung or killed run (#649). It exits once the run
# has ended, after stopping anything the run left behind.
$myStart = Get-StartTicks $PID
$parentStart = Get-StartTicks $myParent
$caller = [int](Get-CimInstance Win32_Process -Filter "ProcessId = $myParent" -ErrorAction SilentlyContinue).ParentProcessId
$callerStart = if ($caller -gt 0) { Get-StartTicks $caller } else { [long]0 }
if ($callerStart -le 0) { $caller = 0 }
Start-Process powershell.exe -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$self`"", '-Watch',
    "$PID", "$myStart", "$myParent", "$parentStart", "$caller", "$callerStart"
) | Out-Null

$mutex = [System.Threading.Mutex]::new($false, $mutexName)
$held = $false
$code = 1
try {
    while (-not $held) {
        Wait-ForMemory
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
        if ((Get-FreeMB) -lt $minFree) {
            $mutex.ReleaseMutex()
            $held = $false
            if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy "memory (it dropped again under $minFree MB)" }
            Write-Host 'heavy: memory dropped before starting; letting go and waiting again.'
            Start-Sleep -Milliseconds ([int]($memoryPoll * 1000))
        }
    }
    $label = ($Command -join ' ')
    if ($label.Length -gt 120) { $label = $label.Substring(0, 120) + '...' }
    $gradlewPath = $null
    if ($isGradle) {
        $resolved = Resolve-Path -LiteralPath $gradlewArg -ErrorAction SilentlyContinue
        $gradlewPath = if ($resolved) { $resolved.Path } else { $gradlewArg }
    }
    [pscustomobject]@{
        pid = $PID; pidStart = $myStart; parentPid = $myParent; parentStart = $parentStart
        seat = Get-Seat; dir = Get-WorkDir; command = $label; sinceTicks = [DateTime]::UtcNow.Ticks; gradlew = $gradlewPath
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $lockPath

    # Tells the wrapped command it runs inside the mutex (disk-sweep.ps1 -Apply checks it, #721). It
    # guards against mistakes, not malice: anyone can set it.
    $env:MAILCRANE_HEAVY = '1'
    & $exe @arguments
    $code = $LASTEXITCODE
    if ($null -eq $code) { $code = 0 }

    if ($isGradle) {
        # Daemons keep their memory after the build (rule 52): stop them before letting go.
        & $gradlewArg --stop | Out-Null
    }
} finally {
    if ($held) {
        Remove-LockIfOurs $PID $myStart
        $mutex.ReleaseMutex()
    }
    $mutex.Dispose()
}
exit $code
