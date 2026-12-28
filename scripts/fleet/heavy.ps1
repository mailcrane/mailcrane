<#
.SYNOPSIS
Runs heavy commands (Gradle, or cargo build/test/clippy/xtask ci) on this machine, at most two cargo jobs
or one other job at a time (#602, #649).

.DESCRIPTION
Takes a machine-wide named mutex, runs the command, and releases it when it ends, even on failure or
Ctrl+C. A run whose process was killed leaves the mutex abandoned, which the next run takes over.

There are two slots, two named mutexes: Global\mailcrane-heavy-job (slot 1) and Global\mailcrane-heavy-job-2
(slot 2). A cargo job takes slot 1, or slot 2 when another cargo job holds slot 1 and at least 6 GB of
memory is available at that moment (MAILCRANE_HEAVY_MIN_FREE_MB_SECOND changes the limit; 4 GB until #1971). So two cargo
jobs may run together. Any other job (Gradle first of all, and a test script) takes both slots, so it runs
alone and no cargo job starts beside it.

Fewer build threads (#1971): every heavy job gets CARGO_BUILD_JOBS=4 (Gradle's cargo-ndk build inherits
it), and a Gradle command --max-workers=2 right after its gradlew, unless the caller set them already as
the variable or the flag, or Gradle's org.gradle.workers.max in GRADLE_OPTS or JAVA_OPTS (then theirs wins). A
[build] jobs in a cargo config or org.gradle.workers.max in gradle.properties is overridden: set the variable
or the flag instead. A Gradle command whose gradlew isn't
a separate argument (powershell -Command "cd android; ./gradlew ...") is run as it is, with a note: the
flag can't be added there safely.

The work always runs in its own powershell.exe, a child of whatever called this script (the PowerShell
tool's shell, Git Bash, a terminal). So the run is never a long-lived shell, and its watchdog can always
stop it, and everything it started, as one tree (#649).

Waiting never holds the mutex (#649):
- Before a Gradle command it waits until at least 4 GB of memory is available (MAILCRANE_HEAVY_MIN_FREE_MB
  changes the limit), and before any other heavy command until at least 2 GB is
  (MAILCRANE_HEAVY_MIN_FREE_MB_OTHER; 1.5 GB until #1971), checking every 15 s. disk-sweep.ps1 never
  waits for memory: it uses almost none and is what frees the disk. While it waits it says every 30 s
  what uses the most, and only then takes the mutex. Claude Code stops background processes (QA's tunnel, dev-mail)
  when memory runs low, so no job starts into that (#1971).
  Once it holds the mutex it checks memory again; if another job took it meanwhile, it lets go and waits
  again. "Available" counts the standby cache, which Windows hands back at once, as the memory that's
  really usable; "free" alone left out 1.5 GB or more and refused builds that fit (#763).
- It waits at most 9 minutes in all (MAILCRANE_HEAVY_MAX_WAIT_SECONDS), for memory or for the mutex,
  then exits 3 with "busy, try later". It never waits forever: if available memory is more than 1 GB
  below Gradle's gate when it starts, or under 512 MB before any other job, it exits 3 at once, since a wait would rarely end in a build (#809), and it ends before a seat's harness would
  move it to the background at 10 minutes, where it invites TaskStop.

The holder writes who it is to %LOCALAPPDATA%\mailcrane\heavy.lock (slot 1) or heavy-2.lock (slot 2),
machine-wide like the mutex (pid, its parent, seat, command, since when); a job holding both slots writes
both files. A run that waits names the holder, and says so plainly when the
holder looks stale.

A watchdog process watches each run. If the process that started the run dies (a seat stopped with
TaskStop, a closed terminal), it stops the run and everything the run started. When the run ends, killed
or not, it stops whatever the run left running: on Windows, cargo, rustc and Gradle don't die with their
parent. So no orphan keeps the mutex, and no orphaned build keeps running beside the next one.

Everything a run starts is in a Windows job object of its own (#1673, scripts/fleet/heavy-jobs.ps1), so
the watchdog, -Cancel and -Release stop every process in the job, never with `taskkill /T`:
that walks parent ids, which Windows reuses, so it missed processes whose parent had exited and could stop
an unrelated process holding a reused id (#1668). sccache's server is started before the job, so the
seats' shared compiler cache never goes down with one run; an adb server a run starts is in its job but
left running, as every seat's emulator sessions use it. A run whose job can't be made falls back to the
processes found under it by parent id, each checked to have started after its parent.

Each run also writes a job record beside the lock file (<lock file>.job-<pid>.json): pid, seat, worktree,
command, cargo target folder, from its start (waiting included) to its end, with the exit code (#1673).
pr-sweep flags a seat still waiting on a job whose process is gone (STALLED WAIT), and disk-sweep keeps
the target folder of every live job.

After a Gradle command it runs `gradlew --stop`, so no daemon keeps its memory (docs/fleet.md rule 52).
For cargo commands it uses the fleet's shared compiler cache when sccache is installed and the seat
doesn't already have RUSTC_WRAPPER set (#531). Before a cargo or Gradle job that uses sccache (RUSTC_WRAPPER or CARGO_BUILD_RUSTC_WRAPPER names it; Gradle's
:app:cargoNdkBuild compiles through it) it starts the server
and checks that it answers a real compile request (`sccache rustc -vV`, at most 15 s a call,
MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS). No answer: it restarts the server once (the line names the seat)
and checks again; still none, the job runs without the cache, and says so. One run restarts it at a time
(a mutex of its own; a run that had to wait for it checks again before restarting, and so does a run
that finds a restart under way once it holds its slot). While another heavy job that uses sccache holds
a slot, or when less of the wait budget is left than a restart costs (3 calls plus 10 s), it doesn't
restart the shared server and the job runs without the cache at once. A restart still breaks cargo runs
outside heavy.ps1 (`cargo check`, rust-analyzer) that compile through it at that moment. These calls
count against the wait budget: about 30 s with a hung server, 75 s with a restart, and up to 3 calls
plus 10 s more (55 s) to wait for another run's restart, plus a call to check again. The cache never
fails a job (#1841). A server so hung that `--stop-server` times out is stopped directly (the process
named sccache(.exe), in the folder of the sccache that was called, with no arguments: the server is
started without any, a client wrapper compiling has some; only while no heavy job that uses sccache holds
a slot), then started again and probed once. If it still doesn't answer, the run writes a stamp
(<lock file>.sccache-skip: UTC time and seat) and for the next 10 minutes
(MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES, a number above 0, else the default) a cargo or Gradle run that finds a
fresh stamp skips the probe and restart and runs uncached at once, with one line saying until when. An
older stamp, one from the future, or an unreadable one is ignored; a successful probe deletes it.
To run a cargo or Gradle job without it, set MAILCRANE_HEAVY_NO_SCCACHE=1 (only `1`, spaces
trimmed; `0` or `true` don't count): RUSTC_WRAPPER and CARGO_BUILD_RUSTC_WRAPPER are dropped for this
run when they name sccache (another wrapper is kept), and sccache isn't called. Only these two
environment variables are handled: a `build.rustc-wrapper` set in a cargo config file still applies. It
passes through `git push` to the pre-push hook as well. A Gradle command that isn't a separate gradlew
argument (`powershell -Command "cd android; ./gradlew ..."`) is not seen as Gradle: no probe, and the
switch doesn't reach it (#1971). The server's log: SCCACHE_ERROR_LOG is set to sccache-server.log in the
cache folder (SCCACHE_DIR, else <main checkout>\.worktrees\sccache) and SCCACHE_LOG=warn, each unless the
seat set it; the log is emptied at a start when over 4 MB, and sits inside disk-sweep's sccache cap (#1850).
For `cargo clippy` it also probes the form clippy calls (`sccache clippy-driver.exe rustc.exe -vV`, the sysroot's own files,
same time limit) once the slot is held; no answer, that job runs without the cache and says so (#1799), and the
server isn't restarted.

Two other ways to call it, instead of a command:
- heavy.ps1 -Cancel stops this seat's own running heavy job(s) (and, for Gradle, its daemons) and frees the
  mutex. Use it, never TaskStop, to stop a heavy job (rule 83). With no job of yours in the slot, it stops
  your own servers running outside it (see below).
- heavy.ps1 -Status says who holds each slot and for how long. Held for over 15 minutes
  (MAILCRANE_HEAVY_STUCK_MINUTES), it adds a HEAVY-STUCK line with the pid and seat and exits 10; pr-sweep
  runs it each table sweep (#1210). It lists servers running outside the slot too, and exits 11 when the
  lock file can't be read.
- heavy.ps1 -Release (the lead only) clears stale holders in both slots: one whose process is gone, whose parent is
  gone, or that has held the mutex for longer than 3 hours (MAILCRANE_HEAVY_MAX_HOLD_MINUTES). It refuses
  to touch a holder that looks healthy, or a process it can't prove is the recorded one.

- A server that never exits holds the mutex only while it builds (#1210): for `cargo xtask dev-mail`
  (or `cargo run ... --bin dev-mail`) it runs the matching `cargo build` steps inside the mutex, releases
  it, and only then starts the server, outside the slot. A failed build never starts it. The server still
  stops when its caller goes away, or with heavy.ps1 -Cancel. Other servers join $KnownServers below.

- Priority (#2020): `heavy.ps1 -Priority cargo xtask dev-mail ...` goes ahead of every queued request that
  isn't priority: while a priority run waits, the others don't take a slot (they keep waiting, inside their
  own wait budget), so it takes the next free one. It never interrupts a run that holds a slot. Two
  priority runs go in the order they started waiting. Only emu.ps1's keeper may ask for it, for the dev-mail
  build: any other caller, or any other command, gets a note and runs as a normal request. The check reads
  the caller's command line, so it guards against mistakes, not malice. A waiting priority run leaves
  <lock file>.priority-<pid> (pid, start time, seat, since when), removed when it holds a slot or ends.

- Under 10 GB free on the repository's drive it refuses at once with exit 3, "disk: X GB free, run
  disk-sweep" (#1067; MAILCRANE_HEAVY_MIN_DISK_GB changes the limit). disk-sweep.ps1 itself is never refused.

Its mutex is the only heavy-job queue: seats no longer take the Synapse lock locks/heavy-job (docs/fleet.md
rule 11). The command it runs sees MAILCRANE_HEAVY=1, so a script such as disk-sweep.ps1 -Apply can check
it's inside the mutex (#721).
In a fleet seat, a PreToolUse hook (scripts/fleet/heavy-guard.ps1) refuses heavy commands that don't go
through this wrapper; it's best-effort, so the rule, not the hook, is what binds. scripts/fleet/heavy.sh
is the Git Bash twin and shares the same mutex.

Stress runs (#2013): a command with -Repeat or a loop with an explicit repeat count is refused with exit 4 while another job that isn't
a stress run waits for a slot.

Shared target (#2343): a cargo job whose CARGO_TARGET_DIR another live heavy job from a different folder
records is refused with exit 2, naming its seat, folder and pid (two worktrees on one target overwrite each
other's artifacts). The same folder, an ended or dead record, and a known server don't count.

Exit codes: the command's own; 2 for usage or a target in use by another folder; 3 when it waited too long; 4 for a refused stress run. A run stopped by its watchdog or
by -Cancel ends with a forced exit code.

.EXAMPLE
scripts/fleet/heavy.ps1 ./gradlew ktlintCheck

.EXAMPLE
scripts/fleet/heavy.ps1 cargo test -p mailcrane-store

.EXAMPLE
scripts/fleet/heavy.ps1 cargo clippy '--' -D warnings
Write the `--` quoted when calling with `&` from Windows PowerShell 5.1, which drops a bare one (#1585): a bare
`--` there is refused with exit 2 and nothing runs. `powershell -File` and Git Bash (heavy.sh) keep it as it is.

.EXAMPLE
scripts/fleet/heavy.ps1 -Cancel
#>
# No param block: every argument is passed through as it is, so the wrapped command's own options
# (`-p`, `-Command`, `--release`) are never taken as this script's. Only a first argument of exactly
# -Cancel, -Release or -Status (and -Watch, used internally) is this script's own, and a first -Priority
# (#2020), which is dropped from the command once checked.
$ErrorActionPreference = 'Stop'
$Command = @($args)

# A bare `--` after the script name is eaten by Windows PowerShell 5.1 when it calls a script that reads $args
# (#1585): `& heavy.ps1 cargo clippy -- -D warnings` reaches this script as `cargo clippy -D warnings`, and cargo
# then answers "unexpected argument '-D'". It can't be put back (nothing says where it stood), so the call is
# refused (exit 2), with the way to write it. Detected from the call as typed ($MyInvocation.Line): a bare `--`
# (the parser's operator token) after the heavy.ps1 token on that statement, beyond the `--` strings in $args. No
# line (powershell -File, -Command from a script block, a dot-sourced test) means no check.
function Get-DroppedDashDash([string] $Line, [object[]] $Passed) {
    $line = "$Line"
    if (-not $line -or $line -notmatch '--') { return $false }
    try {
        $errs = $null
        $tokens = @([System.Management.Automation.PSParser]::Tokenize($line, [ref] $errs))
    } catch { return $false }
    # Every call of heavy.ps1 on the line is read on its own (a line can hold two), at nesting depth 0 only: a block
    # or parenthesis is one argument and PowerShell keeps a `--` inside it. A call is the one that was run when its
    # words, less its bare `--`, are as many as $args holds; a bare `--` that did arrive makes the counts differ.
    for ($at = 0; $at -lt $tokens.Count; $at++) {
        $head = $tokens[$at]
        if ($head.Type -notin 'String', 'Command', 'CommandArgument' -or $head.Content -notmatch '(^|[\\/])heavy\.ps1$') { continue }
        $bare = 0
        $words = 0
        $depth = 0
        $skipNext = $false
        for ($i = $at + 1; $i -lt $tokens.Count; $i++) {
            $t = $tokens[$i]
            if ($t.Type -in 'NewLine', 'StatementSeparator', 'Comment') { break }
            if ($t.Type -eq 'GroupEnd') { if ($depth -eq 0) { break }; $depth--; continue }
            if ($t.Type -eq 'GroupStart') { if ($depth -eq 0) { $words++ }; $depth++; continue }
            if ($depth -gt 0) { continue }
            if ($skipNext) { $skipNext = $false; continue }
            if ($t.Type -eq 'LineContinuation') { continue }
            if ($t.Type -eq 'Operator') {
                if ($t.Content -eq '--') { $bare++; $words++ }
                elseif ($t.Content -in '|', '&&', '||') { break }
                elseif ($t.Content -eq ',') { $words-- }      # a,b is one argument
                elseif ($t.Content -match '^[0-9*]*(>>?|<)$') { $skipNext = $true }      # the redirection's target is no argument
                continue
            }
            $words++
        }
        if ($bare -gt 0 -and ($words - $bare) -eq @($Passed).Count) { return $true }
    }
    return $false
}
if (Get-DroppedDashDash $MyInvocation.Line $args) {
    Write-Host "heavy: a bare -- is dropped by Windows PowerShell 5.1 before this script sees it, so the command would run without it. Write '--' (quoted), as in: heavy.ps1 cargo clippy '--' -D warnings, or run through powershell -File. Nothing was run."
    exit 2
}
if ($Command.Count -eq 0) {
    Write-Host 'usage: scripts/fleet/heavy.ps1 <command...> | -Cancel | -Release | -Status'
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
# Slot 2's lock file (heavy.lock -> heavy-2.lock) and mutex (name + '-2').
$lockPath2 = if ($lockPath -match '\.lock$') { $lockPath -replace '\.lock$', '-2.lock' } else { "$lockPath-2" }
$mutexName2 = "$mutexName-2"
$lockPaths = @($lockPath, $lockPath2)
# Job objects and job records (#1673).
. (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
# The heavy-job log and its sampler (#737).
. (Join-Path $PSScriptRoot 'heavy-log.ps1')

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

function Read-Holder([string] $Path = $lockPath) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try { return (Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json) } catch { return $null }
}

# The recorded holders of both slots, one per process (a job holding both slots is in both files).
function Get-Holders {
    $seen = @{}
    foreach ($p in $lockPaths) {
        $h = Read-Holder $p
        if ($h -and -not $seen.ContainsKey("$($h.pid)")) { $seen["$($h.pid)"] = $true; $h }
    }
}

# Removes the lock files only where they still name this exact run, never a newer holder's record.
function Remove-LockIfOurs([int] $Id, [long] $StartTicks) {
    foreach ($p in $lockPaths) {
        $h = Read-Holder $p
        if ($h -and [int]$h.pid -eq $Id -and [long]$h.pidStart -eq $StartTicks) {
            Remove-Item -Force -LiteralPath $p -ErrorAction SilentlyContinue
        }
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

# A process's descendants as they are now, with their start times, from one process list. A child
# found by parent id counts only if it started after that parent: an older one has the id of a parent that
# exited before this one reused it.
function Get-Descendants([int] $Id, [long] $StartTicks) {
    $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    $found = @()
    $queue = [Collections.Generic.Queue[object]]::new()
    $queue.Enqueue(@($Id, $StartTicks))
    while ($queue.Count -gt 0) {
        $parentId, $parentStart = $queue.Dequeue()
        foreach ($p in $all) {
            if ([int]$p.ParentProcessId -ne $parentId -or [int]$p.ProcessId -eq $parentId -or -not $p.CreationDate) { continue }
            $start = [long]$p.CreationDate.ToUniversalTime().Ticks
            if ($parentStart -gt 0 -and $start -lt $parentStart - 10000) { continue }
            if ($found.Id -contains [int]$p.ProcessId) { continue }
            $found += [pscustomobject]@{ Id = [int]$p.ProcessId; Start = $start }
            $queue.Enqueue(@([int]$p.ProcessId, $start))
        }
    }
    return $found
}

# Stops processes remembered with their start times, each only while it's still the one remembered.
function Stop-Remembered($Processes) {
    foreach ($c in @($Processes)) {
        if (Test-SameStart (Get-StartTicks $c.Id) $c.Start) { Stop-Process -Id $c.Id -Force -ErrorAction SilentlyContinue }
    }
}

# Stops a run and everything it started: its job object (#1673), so a process whose parent has exited is
# stopped too, and nothing outside the job ever is (shared daemons such as adb's server aside). A run with
# no job (one started by a heavy.ps1 from before #1673, or whose job couldn't be made) has its own process
# and its descendants found now stopped, each checked by start time. Returns whether the process is gone
# afterwards.
function Stop-Tree([int] $Id, [long] $StartTicks) {
    if (-not (Stop-HeavyJob $Id $StartTicks) -and (Test-Alive $Id $StartTicks -Sure)) {
        $below = @(Get-Descendants $Id $StartTicks | Where-Object { $_.Id -ne $PID })
        Stop-Process -Id $Id -Force -ErrorAction SilentlyContinue
        Stop-Remembered $below
    }
    for ($i = 0; $i -lt 10 -and (Test-Alive $Id $StartTicks -Sure); $i++) { Start-Sleep -Milliseconds 200 }
    return (-not (Test-Alive $Id $StartTicks -Sure))
}

# One CIM query, tried 3 times 200 ms apart: WMI can fail for a moment on a busy machine, and one
# failed read must not abort a run (#1636). $null when every try failed or found nothing. Tests set
# MAILCRANE_HEAVY_CIM_FAIL to a class name (or *) to make every read of it fail.
function Get-CimRetry([string] $Class, [string] $Filter) {
    if ($env:MAILCRANE_HEAVY_CIM_FAIL -and ($Class -like $env:MAILCRANE_HEAVY_CIM_FAIL)) { return $null }
    for ($try = 1; $try -le 3; $try++) {
        try {
            $found = if ($Filter) { Get-CimInstance $Class -Filter $Filter -ErrorAction Stop } else { Get-CimInstance $Class -ErrorAction Stop }
            if ($found) { return $found }
        } catch {}
        if ($try -lt 3) { Start-Sleep -Milliseconds 200 }
    }
    return $null
}

# The program to run `--stop` with, from the argument that names gradlew (#1972): the argument itself when it ends in
# gradlew or gradlew.bat (after a separator or at the start), else the first such token inside a longer string
# (cmd /c "\"C:\my dir\gradlew.bat\" assembleDebug": a quoted path may hold spaces, a bare one may not), when it exists as a file and the string has no cd or pushd (a relative token would then name another directory's wrapper). $null when there
# is none, such as ./gradlew after a cd inside the command. Only the matched token is ever returned, never another part.
function Get-GradlewToken([string] $Arg) {
    if (-not $Arg) { return $null }
    $name = '(?:[^"''\r\n]*[\\/])?gradlew(?:\.bat)?'
    if ($Arg -match '(?i)^(?:.*[\\/])?gradlew(?:\.bat)?$') { return $Arg }
    $best = $null
    $q = [regex]::Match($Arg, "(?i)([`"'])($name)\1")
    if ($q.Success) { $best = [pscustomobject]@{ Index = $q.Index; Token = $q.Groups[2].Value } }
    $b = [regex]::Match($Arg, "(?i)(?<![^\s`"'])((?:[^\s`"']*[\\/])?gradlew(?:\.bat)?)(?=`$|[\s`"';&|)])")
    if ($b.Success -and (-not $best -or $b.Index -lt $best.Index)) { $best = [pscustomobject]@{ Index = $b.Index; Token = $b.Groups[1].Value } }
    if (-not $best -or -not (Test-Path -LiteralPath $best.Token -PathType Leaf)) { return $null }
    if (-not [IO.Path]::IsPathRooted($best.Token) -and $Arg -match '(?i)(^|[\s;&|(])(cd|chdir|pushd|set-location|sl)(\s|$)') { return $null }
    return $best.Token
}

# Runs `gradlew --stop` for a recorded Gradle run, so its daemons let go of their memory (rule 52).
function Stop-GradleDaemons($Holder) {
    if (-not $Holder -or -not $Holder.gradlew) { return }
    # The record is a file anyone as this user can edit: only a gradlew that exists is run (#1972).
    if ("$($Holder.gradlew)" -notmatch '(?i)(^|[\\/])gradlew(\.bat)?$' -or -not (Test-Path -LiteralPath $Holder.gradlew -PathType Leaf)) { return }
    $ErrorActionPreference = 'Continue'
    try { & $Holder.gradlew --stop 2>&1 | Out-Null } catch { Write-Host "heavy: couldn't stop the Gradle daemons: $($_.Exception.Message)" }
}

# A known server running outside the slot (#1210) leaves a record beside the lock file, so -Cancel can stop
# it and -Status can list it. Records of processes that are gone are deleted as they're read.
function Get-ServerRecordPath([int] $Id) { return "$lockPath.server-$Id" }
function Get-ServerRecords {
    $dir = Split-Path -Parent $lockPath
    $leaf = (Split-Path -Leaf $lockPath) + '.server-*'
    foreach ($f in @(Get-ChildItem -LiteralPath $dir -Filter $leaf -File -ErrorAction SilentlyContinue)) {
        $r = $null
        try { $r = Get-Content -Raw -LiteralPath $f.FullName | ConvertFrom-Json } catch { $r = $null }
        if ($r -and (Test-Alive ([int]$r.pid) ([long]$r.pidStart) -Sure)) { $r }
        elseif ($r) { Remove-Item -Force -LiteralPath $f.FullName -ErrorAction SilentlyContinue }
    }
}

# --- heavy.ps1 -Watch <pid> <start> <parentPid> <parentStart> <callerPid> <callerStart>: the watchdog ---
# The run's parent is the copy of heavy.ps1 that relaunched it; the caller is whoever started that copy
# (the PowerShell tool's shell, Git Bash, a terminal). Either one dying stops the run.
if ($Command[0] -eq '-Watch') {
    $runPid, $runStart, $parentPid, $parentStart = [int]$Command[1], [long]$Command[2], [int]$Command[3], [long]$Command[4]
    $callerPid, $callerStart = [int]$Command[5], [long]$Command[6]
    $poll = if ($env:MAILCRANE_HEAVY_WATCH_SECONDS) { [double]$env:MAILCRANE_HEAVY_WATCH_SECONDS } else { 2 }
    $children = @()
    # A test hook (#2383): the seconds to wait before the first poll, so a test can end a run before it.
    if ($env:MAILCRANE_HEAVY_WATCH_START_DELAY) { Start-Sleep -Milliseconds ([int]([double]$env:MAILCRANE_HEAVY_WATCH_START_DELAY * 1000)) }
    # The run's job object (#1673), held open from the first poll that finds it: the run creates it just
    # after starting this watchdog, and a held handle still reaches what the run left once it has ended.
    $job = $null
    $watchMarker = (Get-HeavyJobRecordPath $lockPath $runPid) + '.watching'
    $watchStarted = [DateTime]::UtcNow
    $lastSnap = [DateTime]::MinValue
    while (Test-Alive $runPid $runStart -Sure) {
        if (-not $job) {
            $job = Open-HeavyJob $runPid $runStart
            # Tells the run it may end: it keeps its handle on the job open until this holds one (#2383), since
            # the job is gone by name once the run has ended, and what the run left would never be stopped.
            if ($job) { try { Set-Content -LiteralPath $watchMarker -Value $PID -ErrorAction Stop } catch {} }
        }
        if (-not (Test-Alive $parentPid $parentStart -Sure) -or
            ($callerPid -gt 0 -and -not (Test-Alive $callerPid $callerStart -Sure))) {
            # The run was killed, and its parent (which waits on it) went with it, between the loop's check
            # and this one: that is a kill, not a caller that went away, so it's logged below as 'killed' (#2241).
            if (-not (Test-Alive $runPid $runStart -Sure)) { break }
            $h = Get-Holders | Where-Object { [int]$_.pid -eq $runPid } | Select-Object -First 1
            Remove-LockIfOurs $runPid $runStart
            Write-Host "heavy: the process that started run $runPid is gone; stopping the run so it frees the mutex."
            if ($h) { Stop-GradleDaemons $h }
            # Through the handle held here: by name, the job is gone once the run's own handle closes.
            if ($job) {
                $null = Stop-HeavyJobProcesses $job
                $job.Dispose()
            } else {
                Stop-Remembered $children
            }
            Remove-Item -Force -LiteralPath $watchMarker -ErrorAction SilentlyContinue
            # Recorded first, as -Cancel does; taken back if the stop fails, so the run, still going, logs its own end.
            Complete-HeavyJobRecord $lockPath $runPid $runStart 'stopped'
            if (Stop-Tree $runPid $runStart) {
                # The run can't log itself now (#737 review).
                Add-HeavyLogRowForRecord (Get-HeavyJobRecordPath $lockPath $runPid) @('stopped') $mutexName
            } else {
                Undo-HeavyJobRecordEnd $lockPath $runPid $runStart 'stopped'
            }
            exit 0
        }
        # Without a job: its descendants, remembered while the run is alive (once it's gone, they can't
        # be found by parent). This watchdog isn't one to stop.
        if (-not $job -and ([DateTime]::UtcNow - $lastSnap).TotalSeconds -ge $poll) {
            $lastSnap = [DateTime]::UtcNow
            $children = @(Get-Descendants $runPid $runStart | Where-Object { $_.Id -ne $PID })
        }
        # Until the job is open, a short sleep (for its first minute): the run waits for it at its end (#2383).
        $sleep = if (-not $job -and ([DateTime]::UtcNow - $watchStarted).TotalSeconds -lt 60) { [Math]::Min($poll, 0.25) } else { $poll }
        Start-Sleep -Milliseconds ([int]($sleep * 1000))
    }
    # The run has ended, killed or not: stop what it left running, which Windows doesn't stop with it.
    # Shared daemons it started (adb's server) are left running for the other seats.
    if ($job) {
        if ($job.Running -gt 0) { $null = Stop-HeavyJobProcesses $job }
        $job.Dispose()
    } else {
        Stop-Remembered $children
    }
    Remove-Item -Force -LiteralPath $watchMarker -ErrorAction SilentlyContinue
    Remove-LockIfOurs $runPid $runStart
    # A run that ended normally has written its own end; one killed from outside hasn't.
    Complete-HeavyJobRecord $lockPath $runPid $runStart 'killed'
    # Its row too (#737 review), unless it ended by itself (it logged) or -Cancel or -Release ended it (they log).
    Add-HeavyLogRowForRecord (Get-HeavyJobRecordPath $lockPath $runPid) @('killed') $mutexName
    exit 0
}

# --- heavy.ps1 -Cancel: stop this seat's own job(s) ---
if ($Command[0] -eq '-Cancel') {
    $holders = @(Get-Holders)
    $seat = Get-Seat
    $mine = Get-WorkDir
    $live = @($holders | Where-Object { Test-Alive ([int]$_.pid) ([long]$_.pidStart) -Sure })
    # Same seat and, when the record has a folder, the same worktree (#1234: dev1's sub-agents share its
    # seat). A record from before #1234 has no folder, and the seat alone decides, as before.
    $own = @($live | Where-Object { $_.seat -eq $seat -and (-not $_.dir -or $_.dir -eq $mine) })
    # No job of yours holds a slot: stop your own servers running outside them (#1210), if any.
    $servers = @(Get-ServerRecords | Where-Object { $_.seat -eq $seat -and (-not $_.dir -or $_.dir -eq $mine) })
    if ($own.Count -eq 0 -and $servers.Count -gt 0) {
        $code = 0
        foreach ($srv in $servers) {
            if (Stop-Tree ([int]$srv.pid) ([long]$srv.pidStart)) {
                Remove-Item -Force -LiteralPath (Get-ServerRecordPath ([int]$srv.pid)) -ErrorAction SilentlyContinue
                Write-Host "heavy: stopped the server $(Format-Holder $srv)."
            } else {
                Write-Host "heavy: couldn't stop the server $(Format-Holder $srv)."
                $code = 1
            }
        }
        exit $code
    }
    if ($live.Count -eq 0) {
        Write-Host 'heavy: no heavy job is running.'
        exit 1
    }
    if ($own.Count -eq 0) {
        $other = $live | Select-Object -First 1
        if ($other.seat -ne $seat) {
            Write-Host "heavy: the running job is $(Format-Holder $other), not $seat's; -Cancel stops only your own."
        } else {
            Write-Host "heavy: the running job is $(Format-Holder $other) in $($other.dir), not in $mine; -Cancel stops only your own."
        }
        exit 1
    }
    $code = 0
    foreach ($h in $own) {
        # Recorded first: the watchdog sees the run gone before this is done and would call it 'killed'.
        Complete-HeavyJobRecord $lockPath ([int]$h.pid) ([long]$h.pidStart) 'cancelled'
        if (-not (Stop-Tree ([int]$h.pid) ([long]$h.pidStart))) {
            # Still running: not cancelled after all, and it writes its own end and log row (#737 review).
            Undo-HeavyJobRecordEnd $lockPath ([int]$h.pid) ([long]$h.pidStart) 'cancelled'
            Write-Host "heavy: couldn't stop $(Format-Holder $h); nothing changed."
            $code = 1
            continue
        }
        Stop-GradleDaemons $h
        Remove-LockIfOurs ([int]$h.pid) ([long]$h.pidStart)
        Complete-HeavyJobRecord $lockPath ([int]$h.pid) ([long]$h.pidStart) 'cancelled'
        # The stopped run can't log itself (#737): its row, from its job record (when it began waiting, when it
        # got the slot), unless one was written already.
        Add-HeavyLogRowForRecord (Get-HeavyJobRecordPath $lockPath ([int]$h.pid)) @('cancelled') $mutexName
        Write-Host "heavy: cancelled $(Format-Holder $h); the mutex is free."
    }
    exit $code
}

# --- heavy.ps1 -Release: the lead clears stale holders (both slots) ---
if ($Command[0] -eq '-Release') {
    if ($env:DEV_SYNC_SEAT -and $env:DEV_SYNC_SEAT -notmatch '(^|\.)lead$') {
        Write-Host 'heavy: -Release is for the lead; use -Cancel to stop your own job.'
        exit 1
    }
    $holders = @(Get-Holders)
    if ($holders.Count -eq 0) {
        Write-Host 'heavy: no holder is recorded.'
        exit 0
    }
    $code = 0
    $released = 0
    $healthy = $false
    foreach ($h in $holders) {
        $why = Get-Staleness $h
        if (-not $why) {
            Write-Host "heavy: $(Format-Holder $h) looks healthy; not touching it."
            $healthy = $true
            continue
        }
        $holderPid = [int]$h.pid
        if (Test-Alive $holderPid ([long]$h.pidStart) -Sure) {
            # Recorded first, as -Cancel does: the watchdog sees the run gone before this is done and would call it 'killed'.
            Complete-HeavyJobRecord $lockPath $holderPid ([long]$h.pidStart) 'released'
            if (-not (Stop-Tree $holderPid ([long]$h.pidStart))) {
                Undo-HeavyJobRecordEnd $lockPath $holderPid ([long]$h.pidStart) 'released'
                Write-Host "heavy: couldn't stop $(Format-Holder $h); nothing changed."
                $code = 1
                continue
            }
            Stop-GradleDaemons $h
        } elseif ((Get-Process -Id $holderPid -ErrorAction SilentlyContinue) -and [long]$h.pidStart -le 0) {
            # A live process with that id that can't be proved to be the recorded one: never kill it.
            Write-Host "heavy: can't tell whether pid $holderPid is still the recorded holder; not touching it."
            $code = 1
            continue
        }
        Remove-LockIfOurs $holderPid ([long]$h.pidStart)
        Complete-HeavyJobRecord $lockPath $holderPid ([long]$h.pidStart) 'released'
        # Its row (#737 review), unless it has one: a holder already gone may have been logged by its watchdog,
        # and one that died with no watchdog left to log it is logged here with the end its record has.
        Add-HeavyLogRowForRecord (Get-HeavyJobRecordPath $lockPath $holderPid) @('released', 'killed', 'stopped') $mutexName
        Write-Host "heavy: released $(Format-Holder $h): $why."
        $released++
    }
    # Healthy holders left beside a released one is still a success.
    if ($code -eq 0 -and $healthy -and $released -eq 0) { $code = 1 }
    exit $code
}

# --- heavy.ps1 -Status: who holds each slot, and for how long (#1210) ---
# Read-only, from the lock files: never takes a mutex. Exit 0 when the slots are free or held for 15 minutes
# or less (MAILCRANE_HEAVY_STUCK_MINUTES), 10 with a HEAVY-STUCK line when one is held longer, so pr-sweep
# can flag it, and 11 when a lock file exists but can't be read. Servers running outside the slots are
# listed too.
if ($Command[0] -eq '-Status') {
    foreach ($srv in (Get-ServerRecords)) {
        Write-Host "heavy: server outside the slot: $(Format-Holder $srv)"
    }
    foreach ($p in $lockPaths) {
        if (-not (Read-Holder $p) -and (Test-Path -LiteralPath $p)) {
            # Maybe caught half-written by a new holder: look once more.
            Start-Sleep -Milliseconds 500
            if (-not (Read-Holder $p) -and (Test-Path -LiteralPath $p)) {
                Write-Host "heavy: can't read the lock file $p; who holds the slot is unknown."
                exit 11
            }
        }
    }
    $holders = @(Get-Holders)
    if ($holders.Count -eq 0) {
        Write-Host 'heavy: the slot is free.'
        exit 0
    }
    $stuckAfter = if ($env:MAILCRANE_HEAVY_STUCK_MINUTES) { [double]$env:MAILCRANE_HEAVY_STUCK_MINUTES } else { 15 }
    $exitCode = 0
    foreach ($h in $holders) {
        $held = ([DateTime]::UtcNow - (Get-SinceUtc $h)).TotalMinutes
        $minutes = [int][Math]::Floor($held)
        $line = "heavy: held by $(Format-Holder $h), $minutes min"
        $stale = Get-Staleness $h
        if ($stale) { $line += " (looks stale: $stale; the lead can run heavy.ps1 -Release)" }
        Write-Host $line
        if ($held -gt $stuckAfter) {
            Write-Host "HEAVY-STUCK: pid $($h.pid), seat $($h.seat), held $minutes min (over $stuckAfter): $($h.command). The seat stops it with heavy.ps1 -Cancel; a stale holder, the lead with -Release."
            $exitCode = 10
        }
    }
    exit $exitCode
}

# --- A command. First, unless this is already the child: relaunch in a child powershell.exe ---
$me = Get-CimRetry Win32_Process "ProcessId = $PID"
# Exit 3, "try later": nothing ran, so it must not read as the command failing (1).
if (-not $me) { Write-Host "heavy: busy: couldn't read this run's parent process from WMI (3 tries); try later."; exit 3 }
$myParent = [int]$me.ParentProcessId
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

# The heavy-job log (#737): one row when this run ends, whatever the way. $logHeldAt is when it got its slot.
$logStarted = [DateTime]::UtcNow
$logHeldAt = $null
$logSampler = $null
$logWritten = $false
function Write-LogRow([string] $Outcome, $ExitCode) {
    if ($script:logWritten) { return }
    $script:logWritten = $true
    $now = [DateTime]::UtcNow
    # The sampler stops on every path, whether this run writes its row or not (#737 review).
    $seen = Stop-HeavySampler $script:logSampler
    $script:logSampler = $null
    $held = $script:logHeldAt
    $wait = if ($held) { ($held - $script:logStarted).TotalSeconds } else { ($now - $script:logStarted).TotalSeconds }
    $ran = if ($held) { ($now - $held).TotalSeconds } else { 0 }
    # Read before the log's mutex is taken: a slow reading under memory pressure never holds up other writers.
    $freeEnd = if ($held -and (Test-HeavyKillExit $ExitCode)) { Read-HeavyFreeMB } else { $null }
    try {
        Use-HeavyLogLock $mutexName {
            # A row written for this run already (by a stopper that thought it gone) isn't written twice. Its
            # record's 'cancelled' alone doesn't count: -Cancel writes it before a stop that can fail (#737 review).
            $haveRecord = $script:jobRecordPath -and $script:myStart
            if ($haveRecord -and (Test-HeavyJobRecordLogged $script:jobRecordPath $script:myStart)) { return }
            Add-HeavyLogRow $script:logStarted (Get-Seat) (Get-HeavyCommandClass $Command) $wait $ran $ExitCode $seen.peak $seen.freeStart $seen.freeMin $Outcome $mutexName
            # A run killed or ended without a normal exit also gets a row in the kill log (#1589).
            if ($held -and (Test-HeavyKillExit $ExitCode)) {
                Add-HeavyKillRow $script:logStarted (Get-Seat) (Get-HeavyCommandClass $Command) $ExitCode $ran $seen.freeStart $freeEnd
            }
            if ($haveRecord) { Set-HeavyJobRecordLogged $script:jobRecordPath $script:myStart }
        }
    } catch {
        [Console]::Error.WriteLine("heavy: couldn't write the heavy log row ($($_.Exception.Message))")
    }
}

# A first -Priority (#2020) is dropped here, checked once the command is known.
$priorityAsked = $false
if ($Command[0] -eq '-Priority') {
    $priorityAsked = $true
    $Command = @($Command | Select-Object -Skip 1)
    if ($Command.Count -eq 0) {
        Write-Host 'usage: scripts/fleet/heavy.ps1 -Priority <command...>'
        exit 2
    }
}

$exe = $Command[0]
$arguments = @($Command | Select-Object -Skip 1)
$gradlewArg = $Command | Where-Object { $_ -match 'gradlew' } | Select-Object -First 1
$isGradle = [bool]$gradlewArg
$isCargo = $exe -match '(^|[\\/])cargo(\.exe|\.cmd|\.bat)?$'
# A cargo job takes one of two slots; any other heavy job (Gradle first) takes both, so it runs alone.
# `cargo xtask ci` runs Gradle too when ANDROID_HOME is set, so it takes both slots as well.
$isXtaskCi = $isCargo -and ($arguments -contains 'xtask') -and ($arguments -contains 'ci')
$exclusive = (-not $isCargo) -or $isXtaskCi
# Available memory each kind of command waits for (#763).
# A Gradle run takes about 3 GB of available memory, and the seat harness's low-memory guard kills idle
# waiters at about 2.4 GB available, so Gradle starts only with room above that (the coach's measurements,
# 22:58). The maintainer lowered Gradle's gate from 5.5 GB to 4 GB on 4 Dec (12:11 UTC). Both are
# parameters, to lower with data.
$DefaultMinGradleMB = 4096   # 4 GB (maintainer decision, 4 Dec 12:11 UTC)
# 2 GB (#1971): Claude Code stopped QA's tunnel and dev-mail for low memory twice with a 1.5 GB floor. The
# maintainer set 2 GB on 11 Dec (#qa, 11:48), with the thread limits below doing the rest.
$DefaultMinOtherMB = 2048
# More than this below its gate at the start, a job doesn't wait at all (#809): the memory rarely comes
# back within the 9 minutes, and the wait only delayed the push that lets CI build it.
$FailFastMarginMB = 1024
# A non-Gradle job is refused at once only under 512 MB, as with the 1.5 GB floor before #1971: between
# that and its 2 GB floor it waits (#1971 review).
$FailFastOtherMB = 512
$minGradle = if ($env:MAILCRANE_HEAVY_MIN_FREE_MB) { [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB } else { $DefaultMinGradleMB }
$DefaultMinSecondMB = 6144   # 6 GB (#1971, from 4): a cargo job takes the second slot only with this much available
$minSecond = if ($env:MAILCRANE_HEAVY_MIN_FREE_MB_SECOND) { [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB_SECOND } else { $DefaultMinSecondMB }
$minOther = if ($env:MAILCRANE_HEAVY_MIN_FREE_MB_OTHER) { [int]$env:MAILCRANE_HEAVY_MIN_FREE_MB_OTHER } else { $DefaultMinOtherMB }
$minFree = if ($isGradle) { $minGradle } else { $minOther }
$needs = if ($isGradle) { 'Gradle needs' } else { 'the floor is' }
$failFastUnder = if ($isGradle) { $minGradle - $FailFastMarginMB } else { [Math]::Min($FailFastOtherMB, $minOther - $FailFastMarginMB) }
$memoryPoll = if ($env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS) { [double]$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS } else { 15 }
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
        $drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot((Get-DiskCheckPath $PSScriptRoot (Get-WorkDir))).Substring(0, 1)) -ErrorAction SilentlyContinue
        if ($drive) { $drive.Free / 1GB } else { -1 }
    }
    if ($diskGB -ge 0 -and $diskGB -lt $minDiskGB) {
        Write-Host ("heavy: disk: {0:N1} GB free (under {1} GB), run disk-sweep: heavy.ps1 powershell -NoProfile -File scripts/fleet/disk-sweep.ps1 -Apply" -f $diskGB, $minDiskGB)
        Write-LogRow 'refused' 3
        exit 3
    }
}

# Servers that never exit (#1210): `cargo xtask dev-mail` held the mutex for 20 minutes and blocked every
# seat. For a command on this list, only its build runs inside the mutex; the server itself then runs
# outside it (still watched, so it dies with its caller). Each entry: the xtask subcommand, and the
# package and binary it runs with `cargo run`.
$KnownServers = @(
    @{ Xtask = 'dev-mail'; Package = 'mailcrane-testkit'; Bin = 'dev-mail' }
)

# Cargo's options that come before the subcommand and take a value (`--manifest-path x`, `-Z x`).
$CargoValueOptions = @('--manifest-path', '--config', '--color', '-Z', '-C')

# The build commands (each an array: exe, then its arguments) that make a known server ready to run, or
# $null for any other command. Cargo's own options before the subcommand (`+stable`, `-q`) are skipped
# to find it. `cargo xtask <server>` builds xtask and the server's binary, the way the alias and xtask's
# own `cargo run` select them, in the caller's checkout, so neither rebuilds outside the mutex. `cargo
# [options] run ... --bin <server> [-- ...]` builds with the same options, minus the server's own.
function Get-ServerBuilds([string] $Exe, [string[]] $Arguments) {
    # .cmd and .bat too: a shim (and the tests' fake cargo) is one.
    if ($Exe -notmatch '(^|[\\/])cargo(\.exe|\.cmd|\.bat)?$' -or $Arguments.Count -eq 0) { return $null }
    $at = 0
    while ($at -lt $Arguments.Count -and ($Arguments[$at] -like '+*' -or $Arguments[$at] -like '-*')) {
        if ($Arguments[$at] -in $CargoValueOptions) { $at++ }
        $at++
    }
    if ($at -ge $Arguments.Count) { return $null }
    $leading = @($Arguments | Select-Object -First $at)
    $rest = @($Arguments | Select-Object -Skip ($at + 1))
    $builds = [System.Collections.Generic.List[object]]::new()
    if ($Arguments[$at] -eq 'xtask' -and $rest.Count -ge 1) {
        $entry = $KnownServers | Where-Object { $_.Xtask -eq $rest[0] } | Select-Object -First 1
        if (-not $entry) { return $null }
        # The checkout the command runs in (the alias finds core/ from there), else this script's own.
        $manifest = Join-Path (Get-WorkDir) 'core\Cargo.toml'
        if (-not (Test-Path -LiteralPath $manifest)) { $manifest = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..\core\Cargo.toml')) }
        # Only a toolchain carries over: the alias brings its own --manifest-path.
        $toolchain = @($leading | Where-Object { $_ -like '+*' })
        $builds.Add([string[]](@($Exe) + $toolchain + @('build', '--manifest-path', $manifest, '--package', 'xtask')))
        $builds.Add([string[]](@($Exe) + $toolchain + @('build', '--manifest-path', $manifest, '-p', $entry.Package, '--bin', $entry.Bin)))
        return , $builds.ToArray()
    }
    if ($Arguments[$at] -eq 'run') {
        $own = [System.Collections.Generic.List[string]]::new()
        foreach ($a in $rest) {
            if ($a -eq '--') { break }
            $own.Add($a)
        }
        $bin = $null
        for ($i = 0; $i -lt $own.Count; $i++) {
            if ($own[$i] -eq '--bin' -and $i + 1 -lt $own.Count) { $bin = $own[$i + 1] }
            elseif ($own[$i] -like '--bin=*') { $bin = $own[$i].Substring(6) }
        }
        if (-not $bin -or -not ($KnownServers | Where-Object { $_.Bin -eq $bin })) { return $null }
        $builds.Add([string[]](@($Exe) + $leading + @('build') + $own.ToArray()))
        return , $builds.ToArray()
    }
    return $null
}
$serverBuilds = Get-ServerBuilds $exe $arguments

# -Priority (#2020): only emu.ps1's keeper, for the dev-mail build. The caller is whoever started the copy
# of this script that relaunched this one, as the watchdog finds it below. Anything else runs as a normal
# request, with a note. The check reads a command line: it stops mistakes (a seat adding the flag to jump
# the queue), it isn't a lock against someone who forges one.
$priority = $false
if ($priorityAsked) {
    $callerPid = [int](Get-CimRetry Win32_Process "ProcessId = $myParent").ParentProcessId
    $callerLine = if ($callerPid -gt 0) { "$((Get-CimRetry Win32_Process "ProcessId = $callerPid").CommandLine)" } else { '' }
    $fromKeeper = $callerLine -match '[\\/]emu\.ps1"?\s+keep-dev-mail(\s|$)'
    $isDevMailBuild = ($serverBuilds -and $exe -match '(^|[\\/])cargo(\.exe|\.cmd|\.bat)?$' -and $arguments -contains 'xtask' -and $arguments -contains 'dev-mail')
    if ($fromKeeper -and $isDevMailBuild) { $priority = $true }
    else { Write-Host "heavy: -Priority is only for the dev-mail build that emu.ps1 starts; running this as a normal request." }
}

# Stress runs (#2013): a 10-run stress job held the slot for 25 minutes while merge-path work waited. A
# command is a stress run when it has a -Repeat or --repeat argument, or a loop with an explicit repeat
# count: PowerShell `for (...; $i -lt N; ...)` or `1..N`, bash `$(seq N)`, `{1..N}` or `while true`, cmd
# `for /L`. A loop over names (`for p in core store`) is one pass, not stress. It is refused with exit 4
# while another heavy job that isn't a stress run waits for a slot (its job record says `waiting`, and
# `stress` is false: both are written by that run itself, from its whole command line, which the record's
# `command` cuts at 120 characters). Only a run starting while one waits is refused: one already running
# isn't stopped. Every other job counts as merge-path work: the command line can't tell a merge-path job
# from any other.
function Test-StressCommand([string[]] $Words) {
    $text = $Words -join ' '
    foreach ($w in @($Words | ForEach-Object { "$_" -split '\s+' })) { if ($w -match '^--?repeat([=:]|$)') { return $true } }
    return [bool]($text -match '\bfor\s*\([^)]*(-lt|-le|<=?)\s*\d+' -or $text -match '\b\d+\s*\.\.\s*\d+\b' -or
        $text -match '\bseq\s+(-\S+\s+)*\d+' -or $text -match '\bfor\s+/L\b' -or $text -match '\bwhile\s+(true|:|\$true|1)\b')
}
$isStress = Test-StressCommand $Command
if (-not $isSweep -and $isStress) {
    $queued = @(Get-HeavyJobRecords $lockPath | Where-Object {
        [int]$_.pid -ne $PID -and $null -eq $_.endedTicks -and $_.waiting -eq $true -and $_.stress -ne $true -and
        (Test-HeavyJobAlive ([int]$_.pid) ([long]$_.pidStart))
    })
    if ($queued.Count -gt 0) {
        Write-Host "heavy: stress run refused: $($queued[0].seat) has a job waiting for a slot ($($queued[0].command)); try again when it has run."
        Write-LogRow 'refused' 4
        exit 4
    }
}

# Available memory in MB: free plus the standby cache Windows reclaims at once (#763). Tests point
# MAILCRANE_HEAVY_FREE_MB_FILE at a file holding a number instead.
# A reading of 0, or none, is unknown ($null), wherever it comes from (#1636): a perf counter can read 0
# while it starts up, and a file being rewritten can read empty. Unknown is never taken as "none free".
# The file, when a test supplies one, is read by Read-HeavyFreeFile (heavy-log.ps1): shared, retried, and unknown
# ($null) when it can't be read: never a number from an earlier read (#2576).
function Get-FreeMB {
    if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) { return (Read-HeavyFreeFile) }
    # The perf counter, 3 tries 500 ms apart (a 0 is retried: it can read 0 while it starts up). The
    # OS's strict free memory understates what is usable (#763), so it stands in only when no try gave
    # a reading: a perf class that can't be read, or one stuck at 0 (broken counters), never waits the
    # whole maximum wait on an unknown reading.
    for ($try = 1; $try -le 3; $try++) {
        $perf = Get-CimRetry Win32_PerfFormattedData_PerfOS_Memory
        if ($perf -and [int]$perf.AvailableMBytes -gt 0) { return [int]$perf.AvailableMBytes }
        if ($try -lt 3) { Start-Sleep -Milliseconds 500 }
    }
    $os = Get-CimRetry Win32_OperatingSystem
    if ($os -and [int]($os.FreePhysicalMemory / 1024) -gt 0) { return [int]($os.FreePhysicalMemory / 1024) }
    return $null
}

# Free memory alone (without the standby cache), only for the messages: the coach compares both (#763).
# Never throws; '?' when there is no reading.
function Get-StrictFreeMB {
    if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) { $mb = Get-FreeMB }
    else {
        $os = Get-CimRetry Win32_OperatingSystem
        $mb = if ($os) { [int]($os.FreePhysicalMemory / 1024) } else { $null }
    }
    if ($mb) { return $mb }
    return '?'
}

function Exit-Busy([string] $Why) {
    Write-Host "heavy: busy: $Why; waited $([int]$maxWait) s, try later."
    $script:code = 3
    Write-LogRow $(if ($Why -like 'memory*') { 'memory-gate' } else { 'timed-out-waiting' }) 3
    exit 3
}

# Waits, without the mutex, until enough memory is free for a Gradle build.
# Records a refusal for the coach (#809): time, seat, command class, available and needed MB.
function Write-Refusal($Available) {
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
        # No reading is written as "unknown", never as an empty field the coach could take for 0 (#1636).
        $shownAvailable = if ($null -eq $Available) { 'unknown' } else { $Available }
        # UTF-8 without a byte order mark, whatever the seat's name (Add-Content writes the ANSI code page in 5.1; -Encoding utf8 adds a BOM there; #1289).
        [IO.File]::AppendAllText($file, "$([DateTime]::UtcNow.ToString('o')),$seat,$kind,$shownAvailable,$minFree`r`n", (New-Object Text.UTF8Encoding $false))
    } catch {
        # A lost refusal record never changes the refusal itself, but one line says it wasn't kept (#1289).
        [Console]::Error.WriteLine("heavy: couldn't record the refusal in $file ($($_.Exception.Message))")
    }
}

function Wait-ForMemory {
    # Far below the gate on the first known reading: refuse at once instead of waiting it out (#809).
    # An unknown reading never refuses (#1636): it waits, and the next known one is checked.
    $checkedFar = $false
    # The table of what uses the most is printed every 30 s, not on every 15 s poll (#1977 review): it all
    # lands in a seat's context.
    $nextTable = [DateTime]::MinValue
    while ($true) {
        $free = Get-FreeMB
        if (-not $checkedFar -and $null -ne $free) {
            $checkedFar = $true
            if ($free -lt $failFastUnder) {
                Write-Refusal $free
                Write-Host ("heavy: not enough memory for a local build ({0:N1} GB available, needs {1:N1}): push and let CI compile (rule 99)." -f ($free / 1024), ($minFree / 1024))
                $script:code = 3
                Write-LogRow 'memory-gate' 3
                exit 3
            }
        }
        if ($null -ne $free -and $free -ge $minFree) { return }
        $shown = if ($null -eq $free) { 'no reading of available memory' } else { "$free MB available" }
        if ([DateTime]::UtcNow -ge $deadline) { Write-Refusal $free; Exit-Busy "memory ($shown, $needs $minFree MB)" }
        if ([DateTime]::UtcNow -ge $nextTable) {
            Write-Host "heavy: waiting for memory: $shown ($(Get-StrictFreeMB) MB free), $needs $minFree MB. Using the most:"
            Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 5 | ForEach-Object {
                Write-Host ("heavy:   {0,-24} {1,6} MB (pid {2})" -f $_.ProcessName, [int]($_.WorkingSet64 / 1MB), $_.Id)
            }
            $nextTable = [DateTime]::UtcNow.AddSeconds([Math]::Max(30, $memoryPoll))
        }
        Start-Sleep -Milliseconds ([int]($memoryPoll * 1000))
    }
}

# Build threads (#1971): every job gets CARGO_BUILD_JOBS, Gradle commands --max-workers, unless set.
$DefaultCargoJobs = 4
$DefaultGradleWorkers = 2

# The arguments with --max-workers=N added when gradlew is the command itself (at the end) or one whole
# argument (cmd /c gradlew.bat assembleDebug: right after it, so it never lands on a later command), and
# nothing sets it already. Otherwise they are left as they are, with a note.
function Add-GradleWorkers([string] $Exe, [string[]] $Arguments) {
    $set = @($Arguments | Where-Object { $_ -match '(^|\s)--max-workers(=|\s|$)' -or $_ -match 'org\.gradle\.workers\.max' })
    if ($set.Count -gt 0) { return $Arguments }
    # Set through Gradle's own variables (#1977 review): the flag would override it with no word.
    if ("$env:GRADLE_OPTS $env:JAVA_OPTS" -match 'org\.gradle\.workers\.max') { return $Arguments }
    $flag = "--max-workers=$DefaultGradleWorkers"
    $whole = '(^|[\\/])gradlew(\.bat)?$'
    if ($Exe -match $whole) { return @($Arguments) + @($flag) }
    for ($i = 0; $i -lt $Arguments.Count; $i++) {
        if ($Arguments[$i] -match $whole) {
            return @($Arguments | Select-Object -First ($i + 1)) + @($flag) + @($Arguments | Select-Object -Skip ($i + 1))
        }
    }
    Write-Host "heavy: couldn't find gradlew or gradlew.bat as a separate argument, so $flag wasn't added; add it yourself (#1971)."
    return $Arguments
}

# A wrapper setting that names sccache: its file name is sccache or sccache.exe, any case, with or
# without a folder (#1841).
function Test-NamesSccache([string] $Value) {
    if (-not $Value) { return $false }
    $leaf = @($Value.Trim().Trim('"') -split '[\\/]')[-1]
    return ($leaf -ieq 'sccache' -or $leaf -ieq 'sccache.exe')
}
# This run, and what it starts, without sccache; any other wrapper is left alone.
function Remove-SccacheWrapper {
    foreach ($name in 'RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WRAPPER') {
        if (Test-NamesSccache ([Environment]::GetEnvironmentVariable($name))) { Remove-Item "Env:\$name" -ErrorAction SilentlyContinue }
    }
}
# The opt-out (#1841): a seat inherits RUSTC_WRAPPER=sccache from start-fleet, and in PowerShell an empty
# value deletes the variable, so it takes a switch of its own. Only `1` counts. Gradle too (#1850): its
# :app:cargoNdkBuild runs cargo with the inherited wrapper, and the daemon this run starts inherits the
# cleaned environment (a daemon started earlier with the wrapper isn't reached; `gradlew --stop` after
# each heavy Gradle run means none should survive).
$noSccache = ($isCargo -or $isGradle) -and ("$env:MAILCRANE_HEAVY_NO_SCCACHE".Trim() -eq '1')
if ($noSccache) {
    Remove-SccacheWrapper
    Write-Host 'heavy: running without sccache (MAILCRANE_HEAVY_NO_SCCACHE=1).'
}

# A wrapper whose program isn't installed (#3189): a seat started while sccache was installed keeps
# RUSTC_WRAPPER=sccache after it's removed, and every cargo run would fail. Dropped from this process (and so
# from the job it starts) only, checked again on each run, so a wrapper installed later comes back. A dropped
# wrapper is not replaced with sccache below: the seat asked for that wrapper, not for ours.
. (Join-Path $PSScriptRoot 'rustc-wrapper.ps1')
$wrapperDropped = $false
if ($isCargo -or $isGradle) {
    foreach ($name in @(Get-MissingRustcWrapper)) {
        $shown = ConvertTo-PrintableWrapper ([Environment]::GetEnvironmentVariable($name))
        Remove-Item "Env:\$name" -ErrorAction SilentlyContinue
        $wrapperDropped = $true
        Write-Host "heavy: $name='$shown' is not installed; running without it."
    }
}

if ($isCargo -and -not $noSccache -and -not $wrapperDropped -and -not $env:RUSTC_WRAPPER -and (Get-Command sccache -ErrorAction SilentlyContinue)) {
    # The main checkout, also from a worktree: the cache is shared by every seat. Outside a repository
    # git writes to stderr, which must not stop the run.
    $ErrorActionPreference = 'Continue'
    $common = (& git rev-parse --path-format=absolute --git-common-dir 2>$null)
    $gitOk = $LASTEXITCODE -eq 0
    $ErrorActionPreference = 'Stop'
    if ($gitOk -and $common) {
        $env:RUSTC_WRAPPER = 'sccache'
        $env:SCCACHE_DIR = Join-Path (Split-Path -Parent $common) '.worktrees\sccache'
        $env:SCCACHE_CACHE_SIZE = '8G'
    }
}

# The server's own log (#1850): a server that dies (os error 10054) left nothing to read, as no log was set.
# SCCACHE_ERROR_LOG is a file in the shared cache folder (inside disk-sweep's 8 GB cap), SCCACHE_LOG=warn
# its level, each only when the seat hasn't set it. Set here, in this process, because the server is started
# from it and inherits both. The file we chose is emptied at start when over 4 MB, so it can't fill the disk;
# a locked file (another server holds it) is left, with a warning, and never stops the run.
$sccacheLogCapBytes = 4MB
function Initialize-SccacheLog {
    try {
        $own = $null
        if (-not $env:SCCACHE_ERROR_LOG) {
            $base = $env:SCCACHE_DIR
            if (-not $base) {
                $ErrorActionPreference = 'Continue'
                $gc = (& git rev-parse --path-format=absolute --git-common-dir 2>$null)
                $ok = $LASTEXITCODE -eq 0
                $ErrorActionPreference = 'Stop'
                if ($ok -and $gc) { $base = Join-Path (Split-Path -Parent $gc) '.worktrees\sccache' }
            }
            if ($base) {
                $null = New-Item -ItemType Directory -Force -Path $base
                $own = Join-Path $base 'sccache-server.log'
                $env:SCCACHE_ERROR_LOG = $own
            }
        }
        if (-not $env:SCCACHE_LOG) { $env:SCCACHE_LOG = 'warn' }
        if ($own -and (Test-Path -LiteralPath $own) -and (Get-Item -LiteralPath $own).Length -gt $sccacheLogCapBytes) {
            try {
                $fs = [IO.File]::Open($own, [IO.FileMode]::Open, [IO.FileAccess]::Write, [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
                try { $fs.SetLength(0) } finally { $fs.Dispose() }
            } catch { Write-Host "heavy: couldn't empty the sccache log $own ($($_.Exception.Message)); going on." }
        }
    } catch { Write-Host "heavy: couldn't set up the sccache log ($($_.Exception.Message)); going on." }
}

# The watchdog: a separate process, so it outlives a hung or killed run (#649). It exits once the run
# has ended, after stopping anything the run left behind.
$myStart = Get-StartTicks $PID
$parentStart = Get-StartTicks $myParent
$caller = [int](Get-CimRetry Win32_Process "ProcessId = $myParent").ParentProcessId
$callerStart = if ($caller -gt 0) { Get-StartTicks $caller } else { [long]0 }
if ($callerStart -le 0) { $caller = 0 }
Remove-Item -Force -LiteralPath "$(Get-HeavyJobRecordPath $lockPath $PID).watching" -ErrorAction SilentlyContinue
$watchdog = Start-Process powershell.exe -WindowStyle Hidden -PassThru -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$self`"", '-Watch',
    "$PID", "$myStart", "$myParent", "$parentStart", "$caller", "$callerStart"
)

# sccache's server is shared by every seat: started here, before the job object, it's never in a run's
# job, so stopping one run never stops it under another (#1673). Already running is fine.
# For a cargo job the server must also answer (#1841): a server that accepts connections but drops every
# compile request ("Failed to send data to or receive data from server", os error 10054) failed every
# clippy run in one worktree for an hour, while `sccache --show-stats` still answered. So it's probed with
# the request cargo makes first, restarted once if it doesn't answer, and left out of this run if it
# still doesn't. Here, before the job object and the mutex wait, so a restart never happens while this
# run holds a slot, and the time it takes counts against the same deadline.
# A value that isn't a number above 0 is ignored: 0 would fail every probe and restart the shared server.
# 15 s: a healthy server answers `rustc -vV` in well under a second, and starts within sccache's own 10 s.
$probeSeconds = 15
$probeSetting = 0.0
if ([double]::TryParse("$env:MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS", [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]$probeSetting) -and $probeSetting -gt 0 -and $probeSetting -le 600) {
    $probeSeconds = $probeSetting
}
# What a restart costs at most: --stop-server, --start-server and a probe, plus 10 s for the rest. A
# restart needs this much of the wait budget left, and a run waits at most this long for another run's.
$restartSeconds = 3 * $probeSeconds + 10
# The restart's own mutex: one run restarts the shared server at a time (#1841).
$sccacheMutexName = "$mutexName-sccache"
# Whether the run holding this slot may be compiling through sccache, so a restart would break it. A
# held slot counts unless its record names a live run that doesn't use sccache: a record not yet
# written, left by a run that has gone, or from before the field, counts as using it.
function Test-MutexFree([string] $Name) {
    $m = [System.Threading.Mutex]::new($false, $Name)
    try {
        $free = $true
        try { $free = $m.WaitOne(0) } catch [System.Threading.AbandonedMutexException] { $free = $true }
        if ($free) { $m.ReleaseMutex() }
        return $free
    } finally { $m.Dispose() }
}
function Test-SlotUsesSccache([string] $Name, [string] $Path) {
    if (Test-MutexFree $Name) { return $false }
    $h = Read-Holder $Path
    if (-not $h) {
        # A waiting run takes a slot for a moment to test it, and a new holder writes its record just
        # after: half a second later, a slot still held with no record is a real holder.
        Start-Sleep -Milliseconds 500
        if (Test-MutexFree $Name) { return $false }
        $h = Read-Holder $Path
    }
    if (-not $h -or -not $h.PSObject.Properties['sccache'] -or $h.sccache -ne $false) { return $true }
    return (-not (Test-Alive ([int]$h.pid) ([long]$h.pidStart) -Sure))
}
# One sccache call, never longer than $probeSeconds in all: a call still running then is abandoned
# (stopped) and counts as failed. Ok is a zero exit with no "failed to send" line; Line is the first
# error line.
function Invoke-Sccache([string] $Exe, [string[]] $CallArgs) {
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = ($CallArgs -join ' ')
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    try { $p = [System.Diagnostics.Process]::Start($psi) }
    catch { return [pscustomobject]@{ Ok = $false; Line = "couldn't run sccache: $($_.Exception.Message)" } }
    $outTask = $p.StandardOutput.ReadToEndAsync()
    $errTask = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit([Math]::Max(0, [int]($probeSeconds * 1000 - $clock.ElapsedMilliseconds)))) {
        try { $p.Kill() } catch {}
        return [pscustomobject]@{ Ok = $false; Line = "no answer within $probeSeconds s"; TimedOut = $true }
    }
    # The output is read to its end, but a process it started (the server, after --start-server) may
    # still hold the pipe: what has come within 2 s, or by the end of the call's time, is enough.
    $readMs = [Math]::Max(0, [Math]::Min(2000, [int]($probeSeconds * 1000 - $clock.ElapsedMilliseconds)))
    try { $null = [System.Threading.Tasks.Task]::WaitAll(@($outTask, $errTask), $readMs) } catch {}
    $text = @(foreach ($t in $errTask, $outTask) { if ($t.Status -eq 'RanToCompletion') { $t.Result } }) -join "`n"
    $lines = @($text -split "\r?\n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $dropped = [bool]($lines | Where-Object { $_ -match 'Failed to send data to or receive data from server' })
    $ok = ($p.ExitCode -eq 0) -and -not $dropped
    $line = @($lines | Where-Object { $_ -match 'error' }) + @($lines) | Select-Object -First 1
    if (-not $line) { $line = "exit code $($p.ExitCode)" }
    return [pscustomobject]@{ Ok = $ok; Line = $line; TimedOut = $false }
}
# The skip window (#1858): after a restart that didn't help, runs for a while go straight to an uncached
# build instead of paying the probe and restart again. A value that isn't a number above 0 is ignored.
$skipMinutes = 10.0
$skipSetting = 0.0
if ([double]::TryParse("$env:MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES", [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]$skipSetting) -and $skipSetting -gt 0 -and $skipSetting -le 1440) {
    $skipMinutes = $skipSetting
}
$skipStamp = "$lockPath.sccache-skip"
# When the stamp's window ends, or $null: no stamp, one that can't be read (half written), one from the
# future (a clock change) or one past its window all count as none.
function Get-SkipUntil {
    try {
        $s = Get-Content -Raw -LiteralPath $skipStamp -ErrorAction Stop | ConvertFrom-Json
        $raw = $s.utc
        # pwsh turns an ISO date string into a DateTime on its own; Windows PowerShell leaves a string.
        $t = if ($raw -is [DateTime]) { $raw.ToUniversalTime() } else { [DateTime]::Parse([string]$raw, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal) }
    } catch { return $null }
    $now = [DateTime]::UtcNow
    if ($t -gt $now) { return $null }
    $end = $t.AddMinutes($skipMinutes)
    if ($end -le $now) { return $null }
    return $end
}
function Write-SkipStamp {
    try {
        $tmp = "$skipStamp.$PID.tmp"
        [pscustomobject]@{ utc = [DateTime]::UtcNow.ToString('o'); seat = (Get-Seat) } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $tmp
        Move-Item -Force -LiteralPath $tmp -Destination $skipStamp
    } catch {}
}
function Remove-SkipStamp { Remove-Item -Force -LiteralPath $skipStamp -ErrorAction SilentlyContinue }
# Stops the hung server itself, when `--stop-server` couldn't reach it. Only a process whose image is
# sccache.exe, from the folder of the sccache this run calls, and with no arguments: the server is started
# without any, while a client wrapper (`sccache rustc ...`) always has some, so a compile in progress is
# never hit. (Matching by being the oldest sccache process would hit a wrapper that outlived the server.)
function Stop-SccacheServer([string] $Exe) {
    $folder = Split-Path -Parent $Exe
    $stopped = 0
    try {
        foreach ($proc in @(Get-CimInstance Win32_Process -Filter "Name = 'sccache.exe'" -ErrorAction Stop)) {
            if (-not $proc.ExecutablePath -or (Split-Path -Parent $proc.ExecutablePath) -ine $folder) { continue }
            $rest = ("$($proc.CommandLine)".Trim() -replace '^"[^"]*"|^\S+', '').Trim()
            if ($rest) { continue }
            try { Stop-Process -Id $proc.ProcessId -Force -ErrorAction Stop; $stopped++ } catch {}
        }
    } catch {}
    return $stopped
}
$sccacheExe = $null
# A cargo or Gradle job whose wrapper names sccache (#1850: Gradle's cargoNdkBuild uses the inherited one).
$sccacheWrapper = @($env:RUSTC_WRAPPER, $env:CARGO_BUILD_RUSTC_WRAPPER | Where-Object { Test-NamesSccache $_ }) | Select-Object -First 1
if (($isCargo -or $isGradle) -and $sccacheWrapper) {
    $found = Get-Command $sccacheWrapper.Trim().Trim('"') -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($found) { $sccacheExe = $found.Source }
}
$skipEnd = if ($sccacheExe) { Get-SkipUntil } else { $null }
if ($skipEnd) {
    Write-Host "heavy: sccache didn't answer lately and a restart didn't help; running this job without it, no probe, until $($skipEnd.ToString('HH:mm:ss')) UTC."
    Remove-SccacheWrapper
} elseif ($sccacheExe) {
    Initialize-SccacheLog
    $null = Invoke-Sccache $sccacheExe @('--start-server')
    $probe = Invoke-Sccache $sccacheExe @('rustc', '-vV')
    if ($probe.Ok) { Remove-SkipStamp }
    if (-not $probe.Ok) {
        # One restart at a time, machine-wide: under a mutex of its own, so a run never stops the server
        # another run has just started. A run that had to wait for it probes again first: the other run
        # may have fixed the server meanwhile.
        $restartMutex = [System.Threading.Mutex]::new($false, $sccacheMutexName)
        $haveRestart = $false
        $busyWith = $null
        try {
            try { $haveRestart = $restartMutex.WaitOne(0) } catch [System.Threading.AbandonedMutexException] { $haveRestart = $true }
            $waited = -not $haveRestart
            $waitFor = [Math]::Min($restartSeconds, ($deadline - [DateTime]::UtcNow).TotalSeconds)
            if ($waited -and $waitFor -gt 0) {
                Write-Host "heavy: sccache didn't answer ($($probe.Line)); another run is restarting its server, waiting for it (at most $([int]$waitFor) s)."
                try { $haveRestart = $restartMutex.WaitOne([TimeSpan]::FromSeconds($waitFor)) }
                catch [System.Threading.AbandonedMutexException] { $haveRestart = $true }
            }
            if (-not $haveRestart) {
                $busyWith = 'another run is restarting it'
            } elseif ($waited) {
                $probe = Invoke-Sccache $sccacheExe @('rustc', '-vV')
                if ($probe.Ok) { Remove-SkipStamp }
            }
            if (-not $probe.Ok -and -not $busyWith) {
                # Every seat shares the server, so a restart breaks any other heavy job compiling through
                # it: no restart while a run that uses it holds a slot. Nor when the restart could use up the
                # rest of the wait budget (prepush-clippy gives 120 s): then this job runs without the cache.
                if ((Test-SlotUsesSccache $mutexName $lockPath) -or (Test-SlotUsesSccache $mutexName2 $lockPath2)) {
                    $busyWith = 'another heavy job is using it'
                } elseif (($deadline - [DateTime]::UtcNow).TotalSeconds -lt $restartSeconds) {
                    $busyWith = 'too little of the wait budget is left'
                }
            }
            if (-not $probe.Ok -and $busyWith) {
                Write-Host "heavy: sccache isn't answering ($($probe.Line)); $busyWith, so its server isn't restarted; running this job without it."
                Remove-SccacheWrapper
            } elseif (-not $probe.Ok) {
                # The line names this seat, so a failure the restart causes elsewhere can be traced here.
                Write-Host "heavy: sccache didn't answer ($($probe.Line)); $(Get-Seat) is restarting its server once."
                $stop = Invoke-Sccache $sccacheExe @('--stop-server')
                if ($stop.TimedOut) {
                    # So hung that it can't be asked to stop (#1858): stop the process itself.
                    $n = Stop-SccacheServer $sccacheExe
                    Write-Host "heavy: sccache --stop-server didn't answer; stopped $n server process(es) directly$(if ($n -eq 0) { ' (none found, or not readable by this user)' })."
                }
                $null = Invoke-Sccache $sccacheExe @('--start-server')
                $probe = Invoke-Sccache $sccacheExe @('rustc', '-vV')
                if ($probe.Ok) {
                    Write-Host 'heavy: sccache answers after the restart.'
                    Remove-SkipStamp
                } else {
                    Write-Host "heavy: sccache isn't answering ($($probe.Line)); running this job without it."
                    Write-Host "heavy: the next runs skip sccache for $($skipMinutes.ToString('0.##', [Globalization.CultureInfo]::InvariantCulture)) min."
                    Write-SkipStamp
                    Remove-SccacheWrapper
                }
            }
        } finally {
            if ($haveRestart) { $restartMutex.ReleaseMutex() }
            $restartMutex.Dispose()
        }
    }
} elseif (-not $isCargo -and -not $isGradle -and (Test-NamesSccache $env:RUSTC_WRAPPER) -and
    (Get-Command $env:RUSTC_WRAPPER.Trim().Trim('"') -CommandType Application -ErrorAction SilentlyContinue)) {
    # Other commands (a Gradle call that isn't a separate gradlew argument too, #1971): no probe, the server
    # is only started, with its log. The wrapper's own path when it is one, as above (#1686).
    $otherSccache = $env:RUSTC_WRAPPER.Trim().Trim('"')
    Initialize-SccacheLog
    $ErrorActionPreference = 'Continue'
    & $otherSccache --start-server 2>&1 | Out-Null
    $ErrorActionPreference = 'Stop'
}
# This run, and everything it starts from here on, in a job object of its own (#1673): the watchdog,
# -Cancel and -Release stop the job, never a tree found by parent ids. The watchdog was started above, so
# it isn't in it.
$jobWhy = ''
$heavyJob = New-HeavyJob $PID $myStart ([ref]$jobWhy)
if (-not $heavyJob) { Write-Host "heavy: couldn't put this run in a job object ($jobWhy); a cancel stops the processes it finds by parent." }

# The job record (#1673): from now, waiting included, until the run ends. pr-sweep reads it for a seat
# still waiting on a job that has died; disk-sweep keeps a live job's target folder.
$jobRecordPath = Get-HeavyJobRecordPath $lockPath $PID
$jobTarget = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR.Replace('/', '\')).TrimEnd('\') } else { $null }
$jobCommand = ($Command -join ' ')
if ($jobCommand.Length -gt 120) { $jobCommand = $jobCommand.Substring(0, 120) + '...' }
# Its log class (#737), from the whole command: a stopper's row for it uses this, not the cut line above.
$jobClass = Get-HeavyCommandClass $Command
function Write-JobRecord($EndedTicks = $null, $ExitCode = $null) {
    try {
        [pscustomobject]@{
            pid = $PID; pidStart = $myStart; seat = Get-Seat; dir = Get-WorkDir; command = $jobCommand
            target = $jobTarget; server = [bool]$serverBuilds; sinceTicks = $script:jobSince; endedTicks = $EndedTicks; exit = $ExitCode
            # Whether this run waits for a slot (false once it holds one, and at its end, a server's too) and
            # whether it is a stress run, from its whole command line (#2013).
            freeMb = $script:jobFreeMb; heldTicks = $script:jobHeldTicks; class = $jobClass; stress = [bool]$script:isStress; waiting = ($null -eq $EndedTicks -and $script:jobWaiting)
        } | ConvertTo-Json -Compress | ForEach-Object { Write-HeavyRecordFile $jobRecordPath $_ }
    } catch {}
}
$jobSince = [DateTime]::UtcNow.Ticks
$jobWaiting = $true
# Records of runs that started over 24 hours ago and have ended are of no use to anyone any more. A
# server's (#1210) runs on all day, and keeps its target folder safe from disk-sweep while it does.
foreach ($old in @(Get-HeavyJobRecords $lockPath)) {
    if ([long]$old.sinceTicks -lt [DateTime]::UtcNow.AddHours(-24).Ticks -and -not (Test-HeavyJobAlive ([int]$old.pid) ([long]$old.pidStart) $old.endedTicks)) {
        Remove-Item -Force -LiteralPath $old.Path, "$($old.Path).logged" -ErrorAction SilentlyContinue
        # What a run killed in the middle of writing a record left beside it (#2848).
        Remove-Item -Force -Path "$([Management.Automation.WildcardPattern]::Escape($old.Path)).tmp-*" -ErrorAction SilentlyContinue
    }
}
Write-JobRecord

# One target folder for two worktrees (#2343): their cargo jobs overwrite each other's crate artifacts, and
# the result is false compile errors. A cargo job is refused (exit 2, before it waits for a slot) while
# another live job from a different folder records the same CARGO_TARGET_DIR. The same folder is fine (cargo's
# own lock serialises its jobs). Not counted: a record with an end, one whose process is gone or was reused
# (Test-HeavyJobAlive checks pidStart), a job that isn't cargo, a known server (#1210), which runs all day, and a run that started later (two that
# start together are not both refused). Only the CARGO_TARGET_DIR variable is compared, not a target-dir in a cargo config.
function Get-FullTargetPath([string] $Path) {
    try { return [IO.Path]::GetFullPath($Path.Replace('/', '\')).TrimEnd('\') } catch { return $null }
}
if ($isCargo -and $jobTarget) {
    $myDir = Get-WorkDir
    $clash = @(Get-HeavyJobRecords $lockPath | Where-Object {
        [int]$_.pid -ne $PID -and $_.target -and $null -eq $_.endedTicks -and
        ("$($_.target)" -and (Get-FullTargetPath "$($_.target)") -ieq $jobTarget) -and
        ("$($_.dir)".Replace('/', '\').TrimEnd('\') -ine $myDir) -and
        ("$($_.class)" -like 'cargo-*' -or ("$($_.class)" -eq '' -and "$($_.command)" -match '(^|[\\/\s])cargo(\.exe|\.cmd|\.bat)?\s')) -and
        $_.server -ne $true -and
        # The earlier run keeps going: two that start together are not both refused.
        ([long]$_.sinceTicks -lt [long]$jobSince -or ([long]$_.sinceTicks -eq [long]$jobSince -and [int]$_.pid -lt $PID)) -and
        (Test-HeavyJobAlive ([int]$_.pid) ([long]$_.pidStart) $_.endedTicks)
    } | Select-Object -First 1)
    if ($clash.Count -gt 0) {
        $c = $clash[0]
        Write-Host "heavy: CARGO_TARGET_DIR $jobTarget is in use by $($c.seat) in $($c.dir) (pid $($c.pid)); set CARGO_TARGET_DIR to a folder of your own, e.g. .worktrees\target-<seat-or-issue>"
        Write-LogRow 'refused' 2
        Remove-Item -Force -LiteralPath $jobRecordPath, "$jobRecordPath.logged" -ErrorAction SilentlyContinue
        exit 2
    }
}

# The priority queue (#2020): a waiting priority run leaves <lock file>.priority-<pid>, and a run that is
# behind it doesn't take a slot. "Behind" is every run that isn't priority, and a priority run that began
# waiting later (ties by pid): plain first come, first served among priority runs. A marker whose run is gone
# is deleted as it is read.
$priorityPath = "$lockPath.priority-$PID"
function Get-PriorityAhead {
    $dir = Split-Path -Parent $lockPath
    $leaf = (Split-Path -Leaf $lockPath) + '.priority-*'
    $mine = [pscustomobject]@{ since = [long]$script:prioritySince; pid = $PID }
    foreach ($f in @(Get-ChildItem -LiteralPath $dir -Filter $leaf -File -ErrorAction SilentlyContinue)) {
        $r = $null
        try { $r = Get-Content -Raw -LiteralPath $f.FullName | ConvertFrom-Json } catch { $r = $null }
        if (-not $r) { continue }
        if ([int]$r.pid -eq $PID) { continue }
        if (-not (Test-Alive ([int]$r.pid) ([long]$r.pidStart) -Sure)) {
            Remove-Item -Force -LiteralPath $f.FullName -ErrorAction SilentlyContinue
            continue
        }
        if (-not $script:priority) { $r; continue }
        if ([long]$r.sinceTicks -lt $mine.since -or ([long]$r.sinceTicks -eq $mine.since -and [int]$r.pid -lt $PID)) { $r }
    }
}
# Whether this run has to let a priority run go first; $true also prints which, once per change.
$priorityReported = $null
function Test-YieldToPriority {
    $ahead = @(Get-PriorityAhead | Select-Object -First 1)
    if ($ahead.Count -eq 0) { $script:priorityReported = $null; return $false }
    $line = "heavy: letting a priority request go first ($($ahead[0].seat), pid $($ahead[0].pid))"
    if ($line -ne $script:priorityReported) { Write-Host $line; $script:priorityReported = $line }
    return $true
}
$prioritySince = [DateTime]::UtcNow.Ticks
if ($priority) {
    [pscustomobject]@{ pid = $PID; pidStart = $myStart; seat = Get-Seat; sinceTicks = $prioritySince } |
        ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $priorityPath
}
function Remove-PriorityMarker { Remove-Item -Force -LiteralPath $priorityPath -ErrorAction SilentlyContinue }

$mutex1 = [System.Threading.Mutex]::new($false, $mutexName)
$mutex2 = [System.Threading.Mutex]::new($false, $mutexName2)
$have1 = $false
$have2 = $false
$held = $false
$code = 1
# Takes a mutex within the timeout; an abandoned one (its holder was killed) is ours now.
function Wait-Mutex($Mutex, [double] $Seconds) {
    try { return $Mutex.WaitOne([TimeSpan]::FromSeconds($Seconds)) }
    catch [System.Threading.AbandonedMutexException] { return $true }
}
function Format-Holders {
    $hs = @(Get-Holders)
    if ($hs.Count -eq 0) { return 'another run' }
    return (($hs | ForEach-Object { Format-Holder $_ }) -join ' and ')
}
function Get-WaitLine {
    $line = "heavy: waiting for $(Format-Holders)"
    $stale = @(Get-Holders | ForEach-Object { Get-Staleness $_ } | Where-Object { $_ }) | Select-Object -First 1
    if ($stale) { $line += " (looks stale: $stale; the lead can run heavy.ps1 -Release)" }
    return $line
}
# What the lock files say about this run, from the first slot it holds, so -Status and -Release see it
# even while it waits for its second slot.
$label = ($Command -join ' ')
if ($serverBuilds) { $label = "build for $label" }
if ($label.Length -gt 120) { $label = $label.Substring(0, 120) + '...' }
$gradlewPath = $null
if ($isGradle) {
    $token = Get-GradlewToken $gradlewArg
    if ($token) {
        $resolved = Resolve-Path -LiteralPath $token -ErrorAction SilentlyContinue
        $gradlewPath = if ($resolved) { $resolved.Path } else { $token }
    }
}
# Whether this run compiles through sccache, in its record: a run that doesn't (the server is broken, or
# the switch is set) never stops another run's restart of the server (#1841).
$usesSccache = [bool]((Test-NamesSccache $env:RUSTC_WRAPPER) -or (Test-NamesSccache $env:CARGO_BUILD_RUSTC_WRAPPER))
$recordWarned = $false
function Write-Records {
    $record = [pscustomobject]@{
        pid = $PID; pidStart = $myStart; parentPid = $myParent; parentStart = $parentStart
        seat = Get-Seat; dir = Get-WorkDir; command = $label; sinceTicks = [DateTime]::UtcNow.Ticks; gradlew = $gradlewPath
        sccache = $usesSccache
    } | ConvertTo-Json -Compress
    # The record is bookkeeping for -Status, -Cancel and -Release; the mutex is the lock. A write that
    # still fails after 5 tries is reported, and the run goes on (#1636).
    $paths = @()
    if ($script:have1) { $paths += $lockPath }
    if ($script:have2) { $paths += $lockPath2 }
    foreach ($path in $paths) {
        for ($try = 1; $try -le 5; $try++) {
            try { Set-Content -Encoding utf8 -LiteralPath $path -Value $record -ErrorAction Stop; break }
            catch {
                if ($try -eq 5) {
                    # An older record left in place would name another holder to -Status, -Cancel and
                    # -Release; removed, they see none. The file may be locked for that too.
                    $why = $_.Exception.Message
                    Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
                    if (-not $script:recordWarned) { Write-Host "heavy: couldn't record the holder ($why); running anyway as pid ${PID}. -Status, -Cancel and -Release may name an older holder or none: to stop this run, stop pid $PID." }
                    $script:recordWarned = $true
                    break
                }
                Start-Sleep -Milliseconds 100
            }
        }
    }
}
function Release-Slots {
    Remove-LockIfOurs $PID $myStart
    if ($script:have2) { $script:mutex2.ReleaseMutex(); $script:have2 = $false }
    if ($script:have1) { $script:mutex1.ReleaseMutex(); $script:have1 = $false }
    $script:held = $false
}
try {
    while (-not $held) {
        if (-not $isSweep) { Wait-ForMemory }
        $reported = $null
        $needMB = $minFree
        if ($exclusive) {
            # Both slots, one after the other: slot 1 first (holding it keeps new cargo jobs out of it), then 2.
            # Each is recorded as soon as it's held, so a wait for slot 2 is visible.
            while (-not $have1) {
                # A request behind a priority run waits in short slices, so one that arrives meanwhile is seen.
                if (-not $isSweep -and (Test-YieldToPriority)) {
                    if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy 'a priority request' }
                    Start-Sleep -Milliseconds 1000
                    continue
                }
                $have1 = Wait-Mutex $mutex1 $(if ($priority) { $mutexPoll } else { [Math]::Min($mutexPoll, 1) })
                if ($have1 -and -not $isSweep -and (Test-YieldToPriority)) { $mutex1.ReleaseMutex(); $have1 = $false; continue }
                if ($have1) { Write-Records; break }
                if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy (Format-Holders) }
                $line = Get-WaitLine
                if ($line -ne $reported) { Write-Host $line; $reported = $line }
            }
            while (-not $have2) {
                $have2 = Wait-Mutex $mutex2 $mutexPoll
                if ($have2) { Write-Records; break }
                if ([DateTime]::UtcNow -ge $deadline) { Release-Slots; Exit-Busy (Format-Holders) }
                # A priority request that arrived while this run waits for slot 2 goes first (#2020): slot 1 is
                # let go, so it isn't stuck behind this run (Gradle) the moment slot 2 frees. Back to slot 1.
                if (-not $isSweep -and (Test-YieldToPriority)) { Release-Slots; break }
                $line = Get-WaitLine
                if ($line -ne $reported) { Write-Host $line; $reported = $line }
            }
            if (-not $have1) { continue }
        } else {
            # A cargo job: slot 1 when slot 2 is free (it runs alone, 2 GB floor); when the other slot is held,
            # whichever slot it takes is the second job's, and needs room for it (6 GB), checked at that moment.
            # Memory is read only when a slot could be taken, never in a tight loop: after a short reading, not
            # again for $memoryPoll (#1977 review: with the 6 GB gate a seat often waits here).
            $nextRead = [DateTime]::UtcNow
            $second = [Math]::Max($minSecond, $minFree)
            $pollMs = [Math]::Max(100, [Math]::Min(2000, [int]($mutexPoll * 1000)))
            $nextLine = [DateTime]::UtcNow
            while ($true) {
                # A priority run waiting goes first: this one takes no slot until it has (or has gone).
                if (-not $isSweep -and (Test-YieldToPriority)) {
                    if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy 'a priority request' }
                    Start-Sleep -Milliseconds $pollMs
                    continue
                }
                if (Wait-Mutex $mutex1 0) {
                    # Is another cargo job in slot 2? Taking it for a moment says so.
                    if (Wait-Mutex $mutex2 0) {
                        $mutex2.ReleaseMutex()
                        $have1 = $true; break
                    }
                    # An unknown reading ($null) is not "enough": the slot is let go and the wait goes on.
                    if ([DateTime]::UtcNow -ge $nextRead) {
                        $freeNow = Get-FreeMB
                        if ($null -ne $freeNow -and $freeNow -ge $second) { $have1 = $true; $needMB = $second; break }
                        $nextRead = [DateTime]::UtcNow.AddSeconds($memoryPoll)
                    }
                    $mutex1.ReleaseMutex()
                } elseif (Wait-Mutex $mutex2 0) {
                    if ([DateTime]::UtcNow -ge $nextRead) {
                        $freeNow = Get-FreeMB
                        if ($null -ne $freeNow -and $freeNow -ge $second) { $have2 = $true; $needMB = $second; break }
                        $nextRead = [DateTime]::UtcNow.AddSeconds($memoryPoll)
                    }
                    $mutex2.ReleaseMutex()
                }
                if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy (Format-Holders) }
                if ([DateTime]::UtcNow -ge $nextLine) {
                    $line = Get-WaitLine
                    if ($line -ne $reported) { Write-Host $line; $reported = $line }
                    $nextLine = [DateTime]::UtcNow.AddSeconds($mutexPoll)
                }
                Start-Sleep -Milliseconds $pollMs
            }
            Write-Records
        }
        $held = $true
        $jobWaiting = $false
        Write-JobRecord
        # Checked again while holding the slot: another job may have taken the memory meanwhile. Not for
        # disk-sweep, which never waits for memory.
        $freeNow = Get-FreeMB
        $script:jobFreeMb = if ($freeNow -gt 0) { $freeNow } else { $null }
        if (-not $isSweep -and ($null -eq $freeNow -or $freeNow -lt $needMB)) {
            Release-Slots
            $jobWaiting = $true
            Write-JobRecord
            $why = if ($null -eq $freeNow) { 'no reading of available memory' } else { "it dropped again under $needMB MB" }
            if ([DateTime]::UtcNow -ge $deadline) { Exit-Busy "memory ($why)" }
            Write-Host "heavy: memory before starting: $why; letting go and waiting again."
            Start-Sleep -Milliseconds ([int]($memoryPoll * 1000))
        }
    }

    # It holds a slot now: no longer waiting ahead of anyone (#2020).
    Remove-PriorityMarker
    # From here the run is timed and sampled for the log (#737); the job record says when it got the slot.
    $logHeldAt = [DateTime]::UtcNow
    $script:jobHeldTicks = $logHeldAt.Ticks
    Write-JobRecord
    $logSampler = Start-HeavySampler $PID

    # Another run may have started restarting the shared server after this run's probe and before it
    # took its slot (that run's slot check didn't see it): its compile requests would be dropped, so it
    # waits for the restart to end, at most what a restart costs. Gradle too: its cargoNdkBuild compiles
    # through the inherited wrapper. A cargo job then checks the server again, and runs without it if it
    # still doesn't answer (that restart may have failed). Gradle is probed the same way (#1850).
    if ($usesSccache) {
        $restartMutex = [System.Threading.Mutex]::new($false, $sccacheMutexName)
        $idle = $false
        try {
            try { $idle = $restartMutex.WaitOne(0) } catch [System.Threading.AbandonedMutexException] { $idle = $true }
            if (-not $idle) {
                Write-Host 'heavy: another run is restarting the sccache server; waiting for it to finish.'
                try { $idle = $restartMutex.WaitOne([TimeSpan]::FromSeconds($restartSeconds)) } catch [System.Threading.AbandonedMutexException] { $idle = $true }
                if ($sccacheExe) {
                    $probe = Invoke-Sccache $sccacheExe @('rustc', '-vV')
                    if (-not $probe.Ok) {
                        Write-Host "heavy: sccache isn't answering ($($probe.Line)); running this job without it."
                        Remove-SccacheWrapper
                        $usesSccache = $false
                        Write-Records
                    }
                }
            }
        } finally {
            if ($idle) { $restartMutex.ReleaseMutex() }
            $restartMutex.Dispose()
        }
    }

    # Clippy (#1799): a server that answers `sccache rustc -vV` can still turn away the form clippy
    # calls, `sccache clippy-driver rustc ...` ("Compiler not supported"). Probe that form once the slot
    # is held; no answer, this job runs without the cache. The shared server is left alone: it is not
    # broken for the other jobs. Without a sysroot or a clippy-driver the form is unverified, so it counts as not answering.
    if ($usesSccache -and $sccacheExe -and $isCargo) {
        # The subcommand is the first argument that is no option, after an optional `+toolchain`; a global option that takes
        # a value (`--manifest-path x clippy`) is skipped with its value. Clippy runs for `cargo clippy` and for the xtask
        # commands that run it themselves: `xtask ci` and `xtask lint` (core/xtask/src/main.rs, `lint`), whose clippy
        # calls use sccache the same way. `cargo test clippy`, `-p clippy` or `--features clippy` are not clippy runs.
        $toolchain = $null
        $positional = New-Object System.Collections.Generic.List[string]
        $valueOptions = @('--manifest-path', '--config', '--color', '--target-dir', '--target', '-Z', '-C', '--package', '-p', '--features', '-F', '--profile')
        $argList = @($arguments)
        for ($ai = 0; $ai -lt $argList.Count; $ai++) {
            $a = [string]$argList[$ai]
            if ($a -ceq '--') { break }
            if ($ai -eq 0 -and $a -cmatch '\A\+[A-Za-z0-9._-]+\z') { $toolchain = $a; continue }
            if ($a.StartsWith('-')) { if (($valueOptions -ccontains $a)) { $ai++ }; continue }
            $positional.Add($a)
            if ($positional.Count -ge 2) { break }
        }
        $sub = if ($positional.Count -ge 1) { $positional[0] } else { '' }
        $runsClippy = ($sub -ceq 'clippy') -or ($sub -ceq 'xtask' -and $positional.Count -ge 2 -and ($positional[1] -ceq 'ci' -or $positional[1] -ceq 'lint'))
        if ($runsClippy) {
            $rustcCmd = Get-Command rustc -ErrorAction SilentlyContinue | Select-Object -First 1
            $sysroot = $null
            if ($rustcCmd) {
                # Bounded like every other call here: a rustup proxy that hangs must not hold the slot.
                try {
                    $psi = New-Object System.Diagnostics.ProcessStartInfo
                    $psi.FileName = $rustcCmd.Source
                    # The toolchain of the cargo being run: a `+toolchain` argument goes to rustc's proxy too.
                    $psi.Arguments = if ($toolchain) { "$toolchain --print sysroot" } else { '--print sysroot' }
                    $psi.UseShellExecute = $false
                    $psi.CreateNoWindow = $true
                    $psi.RedirectStandardOutput = $true
                    $psi.RedirectStandardError = $true
                    $sp = [System.Diagnostics.Process]::Start($psi)
                    $so = $sp.StandardOutput.ReadToEndAsync()
                    $null = $sp.StandardError.ReadToEndAsync()
                    if ($sp.WaitForExit($probeSeconds * 1000) -and $sp.ExitCode -eq 0) { $sysroot = @("$($so.Result)" -split "\r?\n" | Where-Object { $_.Trim() })[0] }
                    else { try { $sp.Kill() } catch {} }
                } catch {}
            }
            $binDir = if ($sysroot) { Join-Path "$sysroot".Trim() 'bin' } else { $null }
            $driver = if ($binDir) { Join-Path $binDir 'clippy-driver.exe' } else { $null }
            $realRustc = if ($binDir) { Join-Path $binDir 'rustc.exe' } else { $null }
            if ($driver -and (Test-Path -LiteralPath $driver) -and (Test-Path -LiteralPath $realRustc)) {
                $clippyProbe = Invoke-Sccache $sccacheExe @("`"$driver`"", "`"$realRustc`"", '-vV')
                $clippyOk = $clippyProbe.Ok
                $clippyLine = $clippyProbe.Line
            } else {
                $clippyOk = $false
                $clippyLine = "couldn't find clippy-driver in the rustc sysroot"
            }
            if (-not $clippyOk) {
                Write-Host "heavy: sccache didn't answer for clippy ($clippyLine); running this job without it."
                Remove-SccacheWrapper
                $usesSccache = $false
                Write-Records
            }
        }
    }

    # Tells the wrapped command it runs inside the mutex (disk-sweep.ps1 -Apply checks it, #721). It
    # guards against mistakes, not malice: anyone can set it.
    $env:MAILCRANE_HEAVY = '1'
    # Fewer build threads (#1971), so a build's peak leaves room for everything else. The caller's own
    # setting wins. Every job, not only cargo: Gradle's cargoNdkBuild and a cargo inside cmd /c inherit it.
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = "$DefaultCargoJobs" }
    if ($isGradle) { $arguments = @(Add-GradleWorkers $exe $arguments) }
    if ($serverBuilds) {
        # A known server (#1210): only its build, here; the server runs after the mutex is released.
        foreach ($build in $serverBuilds) {
            Write-Host "heavy: building for a server: $($build -join ' ')"
            & $build[0] @($build | Select-Object -Skip 1)
            $code = $LASTEXITCODE
            if ($null -eq $code) { $code = 0 }
            if ($code -ne 0) { break }
        }
    } else {
        & $exe @arguments
        $code = $LASTEXITCODE
        if ($null -eq $code) { $code = 0 }
    }

    if ($isGradle) {
        # Daemons keep their memory after the build (rule 52): stop them before letting go. A stop that can't run is a
        # note and never the build's exit code (#1972).
        if (-not $gradlewPath) {
            Write-Host "heavy: couldn't pick out gradlew in '$gradlewArg', so the Gradle daemons weren't stopped; run gradlew --stop yourself (rule 52, #1972)."
        } else {
            $savedPreference = $ErrorActionPreference
            try {
                $ErrorActionPreference = 'Continue'
                $null = & $gradlewPath --stop 2>&1
            } catch {
                Write-Host "heavy: couldn't stop the Gradle daemons: $($_.Exception.Message)"
            } finally {
                $ErrorActionPreference = $savedPreference
            }
        }
    }
} finally {
    Remove-PriorityMarker
    Remove-LockIfOurs $PID $myStart
    Release-Slots
    $mutex1.Dispose()
    $mutex2.Dispose()
    # After the slot is let go (#737 review): stopping the sampler never holds up the next run. The log has its own mutex.
    Write-LogRow $(if ($code -eq 0) { 'ok' } else { 'failed' }) $code
    # A server (#1210) runs on with the record ended: its process is still alive, so it reads as live.
    Write-JobRecord ([DateTime]::UtcNow.Ticks) $code
    # Not ending before the watchdog holds this run's job (#2383): the job is gone by name once this process has
    # ended, and a run that ends before the watchdog's first poll would leave what it started unstopped. Bounded
    # (30 s), and not when the watchdog is gone or there's no job; a server runs on, so the watchdog finds it.
    if ($heavyJob -and -not $serverBuilds -and $watchdog) {
        $watchMarker = "$jobRecordPath.watching"
        $until = [DateTime]::UtcNow.AddSeconds(30)
        while (-not (Test-Path -LiteralPath $watchMarker) -and -not $watchdog.HasExited -and [DateTime]::UtcNow -lt $until) { Start-Sleep -Milliseconds 100 }
        if (-not (Test-Path -LiteralPath $watchMarker) -and -not $watchdog.HasExited) {
            Write-Host 'heavy: the watchdog had not opened this run''s job after 30 s; what the run left running may not be stopped.'
        }
        Remove-Item -Force -LiteralPath $watchMarker -ErrorAction SilentlyContinue
    }
}
if ($serverBuilds) {
    if ($code -ne 0) {
        Write-Host "heavy: the build failed (exit $code); the server was not started."
        exit $code
    }
    # Outside the mutex, so it never holds the slot while it serves. Still this process's child, so the
    # watchdog stops it when its caller goes away.
    Remove-Item Env:\MAILCRANE_HEAVY -ErrorAction SilentlyContinue
    Write-Host "heavy: built; the heavy slot is free. Running the server outside it: $($Command -join ' ')"
    Write-Host 'heavy: stop it with heavy.ps1 -Cancel (or by ending this command).'
    $record = Get-ServerRecordPath $PID
    [pscustomobject]@{
        pid = $PID; pidStart = $myStart; parentPid = $myParent; parentStart = $parentStart
        seat = Get-Seat; dir = Get-WorkDir; command = ($Command -join ' '); sinceTicks = [DateTime]::UtcNow.Ticks
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $record
    try {
        & $exe @arguments
        $code = $LASTEXITCODE
        if ($null -eq $code) { $code = 0 }
    } finally {
        Remove-Item -Force -LiteralPath $record -ErrorAction SilentlyContinue
    }
}
exit $code
