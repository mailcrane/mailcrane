<#
.SYNOPSIS
Runs one heavy command (Gradle, or cargo build/test/clippy/xtask ci) at a time on this machine (#602).

.DESCRIPTION
Takes the machine-wide named mutex Global\mailcrane-heavy-job, runs the command, and releases the mutex
when it ends, even on failure or Ctrl+C. A run whose process was killed leaves the mutex abandoned, which
the next run takes over, so a lock is never left stale. While another run holds it, this waits and says
who has it (from a small info file next to the mutex), rather than failing.

Before a Gradle command it waits until at least 4 GB of memory is free (MAILCRANE_HEAVY_MIN_FREE_MB
changes the limit), saying every 30 s what is using the most memory. It never fails for that: it waits
and checks again. After a Gradle command it runs `gradlew --stop`, so no daemon keeps its memory
(docs/fleet.md rule 52).

For cargo commands it uses the fleet's shared compiler cache when sccache is installed and the seat
doesn't already have RUSTC_WRAPPER set: the same values start-fleet.ps1 gives a seat (#531), so a seat
started before sccache was installed benefits without a restart.

Every heavy command shares the one mutex. (A second slot for targeted cargo runs was tried and withdrawn:
memory readings showed it was not safe.)

The Synapse lock locks/heavy-job is still taken too, so other seats can see the queue (docs/fleet.md).
In a fleet seat, a PreToolUse hook (scripts/fleet/heavy-guard.ps1, installed by start-fleet.ps1 in each
seat worktree's .claude/settings.local.json) refuses heavy commands that don't go through this wrapper.
That guard is best-effort: `bash -c "cargo test"`, `cargo +stable test` or an alias like `cargo t` get
past it, so the rule, not the hook, is what binds. scripts/fleet/heavy.sh is the Git Bash twin and shares
the same mutex.

.EXAMPLE
scripts/fleet/heavy.ps1 ./gradlew ktlintCheck

.EXAMPLE
scripts/fleet/heavy.ps1 cargo test -p mailcrane-store
#>
# No param block: every argument is passed through as it is, so the wrapped command's own options
# (`-p`, `-Command`, `--release`) are never taken as this script's.
$ErrorActionPreference = 'Stop'
$Command = @($args)
if ($Command.Count -eq 0) {
    Write-Host 'usage: scripts/fleet/heavy.ps1 <command...>'
    exit 2
}

$exe = $Command[0]
$arguments = @($Command | Select-Object -Skip 1)
$isGradle = [bool]($Command | Where-Object { $_ -match 'gradlew' })
$isCargo = $exe -match '(^|[\\/])cargo(\.exe)?$'

# Free memory in MB. Tests point MAILCRANE_HEAVY_FREE_MB_FILE at a file holding a number instead.
function Get-FreeMB {
    if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) {
        return [int](Get-Content -Raw $env:MAILCRANE_HEAVY_FREE_MB_FILE).Trim()
    }
    $os = Get-CimInstance Win32_OperatingSystem
    return [int]($os.FreePhysicalMemory / 1024)
}

# Waits until enough memory is free for a Gradle build, saying what uses the most meanwhile.
function Wait-ForMemory {
    $minFree = if ($env:MAILCRANE_HEAVY_MIN_FREE_MB) { [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB } else { 4096 }
    $poll = if ($env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS) { [int]$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS } else { 30 }
    while ($true) {
        $free = Get-FreeMB
        if ($free -ge $minFree) { return }
        Write-Host "heavy: waiting for memory: $free MB free, Gradle needs $minFree MB. Using the most:"
        Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 5 | ForEach-Object {
            Write-Host ("heavy:   {0,-24} {1,6} MB (pid {2})" -f $_.ProcessName, [int]($_.WorkingSet64 / 1MB), $_.Id)
        }
        Start-Sleep -Seconds $poll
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

$name = 'Global\mailcrane-heavy-job'
$infoDir = Join-Path $env:LOCALAPPDATA 'mailcrane'
New-Item -ItemType Directory -Force $infoDir | Out-Null
$info = Join-Path $infoDir (($name -replace '^Global\\', '') + '.info')

$mutex = [System.Threading.Mutex]::new($false, $name)
$held = $false
$code = 1
try {
    while (-not $held) {
        try {
            $held = $mutex.WaitOne([TimeSpan]::FromSeconds(15))
        } catch [System.Threading.AbandonedMutexException] {
            # Its holder was killed: the mutex is ours now, and nothing is left stale.
            $held = $true
        }
        if (-not $held) {
            $who = if (Test-Path $info) { (Get-Content -Raw $info).Trim() } else { 'another run' }
            Write-Host "heavy: waiting for $who"
        }
    }
    $seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { Split-Path -Leaf (Get-Location) }
    $label = ($Command -join ' ')
    if ($label.Length -gt 120) { $label = $label.Substring(0, 120) + '...' }
    "$seat (pid $PID) since $(Get-Date -Format HH:mm:ss): $label" | Set-Content -Encoding utf8 $info

    # Checked while holding the mutex, so no other heavy job starts and takes the memory meanwhile.
    if ($isGradle) { Wait-ForMemory }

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
        Remove-Item -Force $info -ErrorAction SilentlyContinue
        $mutex.ReleaseMutex()
    }
    $mutex.Dispose()
}
exit $code
