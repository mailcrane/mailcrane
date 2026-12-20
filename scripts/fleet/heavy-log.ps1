<#
.SYNOPSIS
Shared by heavy.ps1 (#737): the heavy-job log, one CSV row per run, and the sampler of Java memory.
Dot-source it; it defines functions, and runs nothing.

.DESCRIPTION
The log is <main checkout>/.worktrees/heavy-log.csv (MAILCRANE_HEAVY_LOG_FILE in the tests, which write no log without it; when no git
checkout is found, %LOCALAPPDATA%\mailcrane\heavy-log.csv). Columns:
  started_utc,seat,command_class,queue_wait_s,run_s,exit,peak_java_mb,free_mb_start,free_mb_min,outcome
It holds a class of command, never a command line, a path or an argument. Times are ISO 8601 UTC and numbers
use '.' whatever the locale, so retro.ps1 and the coach read it as it is. At about 5 MB (MAILCRANE_HEAVY_LOG_MAX_BYTES)
the file moves to heavy-log.1.csv, replacing the last one.
Outcomes: ok, failed, cancelled, timed-out-waiting, memory-gate, refused (a disk or stress refusal), and for a run
stopped from outside, stopped (the watchdog, when its caller went away), killed (it died some other way) and
released (-Release). A field that couldn't be known (a cancelled run's peak, say) is empty. peak_java_mb is the run's own process tree
only: a Gradle daemon it reused rather than started (left by a run stopped before its `--stop`, or an IDE's)
isn't counted, so such a row reads low.
Rows are appended under a short named mutex, so the runs that write (the holder after its run, a waiter that
gave up, -Cancel, -Release or the watchdog for a run they ended) never interleave. Each run gets exactly one row:
whoever writes it leaves a marker beside the run's job record (<record>.logged, holding the run's start time)
under that mutex, and no one writes a row for a run already marked. A file of its own, so no rewrite of the
record (the run's, a stopper's) can wipe it.
A failed write never changes a run: one line on stderr says the row wasn't kept.
#>

$script:HeavyLogHeader = 'started_utc,seat,command_class,queue_wait_s,run_s,exit,peak_java_mb,free_mb_start,free_mb_min,outcome'

function Get-HeavyLogPath {
    if ($env:MAILCRANE_HEAVY_LOG_FILE) { return $env:MAILCRANE_HEAVY_LOG_FILE }
    # A test's own mutex means a test's run: it never writes to the real log.
    if ($env:MAILCRANE_HEAVY_MUTEX) { return $null }
    $common = $null
    try {
        $ErrorActionPreference = 'Continue'
        $common = & git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir 2>$null
        if ($LASTEXITCODE -ne 0) { $common = $null }
        # The trusted copy of scripts/fleet (#2594) is no checkout: the caller's repository is the working directory's.
        if (-not $common) {
            $common = & git rev-parse --path-format=absolute --git-common-dir 2>$null
            if ($LASTEXITCODE -ne 0) { $common = $null }
        }
    } catch { $common = $null }
    if ($common) {
        $main = Split-Path -Parent ("$common".Replace('/', '\').TrimEnd('\'))
        return (Join-Path $main '.worktrees\heavy-log.csv')
    }
    $dir = Join-Path $env:LOCALAPPDATA 'mailcrane'
    return (Join-Path $dir 'heavy-log.csv')
}

# The class of a command, from its first one or two words: never the command line itself.
function Get-HeavyCommandClass([string[]] $Words) {
    $words = @($Words | ForEach-Object { "$_" })
    if ($words.Count -eq 0) { return 'other' }
    $gradleAt = -1
    for ($i = 0; $i -lt $words.Count; $i++) { if ($words[$i] -match 'gradlew') { $gradleAt = $i; break } }
    if ($gradleAt -ge 0) {
        $tasks = @($words | Select-Object -Skip ($gradleAt + 1) | Where-Object { $_ -notmatch '^-' })
        $text = $tasks -join ' '
        if ($text -match '(?i)roborazzi') { return 'gradle-roborazzi' }
        if ($text -match '(?i)connected') { return 'gradle-connected' }
        if ($text -match '(?i)lint|detekt') { return 'gradle-lint' }
        if ($text -match '(?i)assemble|bundle') { return 'gradle-assemble' }
        if ($text -match '(?i)test') { return 'gradle-test' }
        if ($text -match '(?i)build|compile') { return 'gradle-assemble' }
        return 'other'
    }
    if ($words[0] -match '(^|[\\/])cargo(\.exe|\.cmd|\.bat)?$') {
        $sub = @($words | Select-Object -Skip 1 | Where-Object { $_ -notmatch '^[-+]' } | Select-Object -First 1)
        switch -Regex ($sub) {
            '^(test|nextest|t)$' { return 'cargo-test' }
            '^clippy$' { return 'cargo-clippy' }
            '^(build|b|check|c|doc|bench|run|r)$' { return 'cargo-build' }
            '^xtask$' { return 'cargo-xtask' }
        }
    }
    return 'other'
}

function Format-HeavyLogNumber($Value) {
    if ($null -eq $Value -or "$Value" -eq '') { return '' }
    return [string]::Format([Globalization.CultureInfo]::InvariantCulture, '{0:0.#}', [double]$Value)
}

# Appends one row. $null for a field that isn't known.
function Add-HeavyLogRow([DateTime] $Started, [string] $Seat, [string] $Class, $QueueWait, $Run, $ExitCode, $PeakMb, $FreeStart, $FreeMin, [string] $Outcome, [string] $LockName) {
    $path = $null
    $lock = $null
    $have = $false
    try {
        $path = Get-HeavyLogPath
        if (-not $path) { return }
        $dir = Split-Path -Parent $path
        if ($dir) { New-Item -ItemType Directory -Force $dir | Out-Null }
        $safeSeat = ($Seat -replace '[^A-Za-z0-9._-]', '_')
        $fields = @(
            $Started.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', [Globalization.CultureInfo]::InvariantCulture), $safeSeat, $Class,
            (Format-HeavyLogNumber $QueueWait), (Format-HeavyLogNumber $Run), (Format-HeavyLogNumber $ExitCode),
            (Format-HeavyLogNumber $PeakMb), (Format-HeavyLogNumber $FreeStart), (Format-HeavyLogNumber $FreeMin), $Outcome
        )
        $lock = [System.Threading.Mutex]::new($false, "$LockName-log")
        try { $have = $lock.WaitOne(5000) } catch [System.Threading.AbandonedMutexException] { $have = $true }
        if (-not $have) { throw 'the log is locked by another writer' }
        $max = if ($env:MAILCRANE_HEAVY_LOG_MAX_BYTES) { [long]$env:MAILCRANE_HEAVY_LOG_MAX_BYTES } else { 5MB }
        if ((Test-Path -LiteralPath $path) -and (Get-Item -LiteralPath $path).Length -ge $max) {
            Move-Item -Force -LiteralPath $path -Destination ([IO.Path]::ChangeExtension($path, '1.csv'))
        }
        $text = ''
        if (-not (Test-Path -LiteralPath $path)) { $text = "$script:HeavyLogHeader`r`n" }
        $text += ($fields -join ',') + "`r`n"
        # UTF-8 without a byte order mark.
        [IO.File]::AppendAllText($path, $text, (New-Object Text.UTF8Encoding $false))
    } catch {
        [Console]::Error.WriteLine("heavy: couldn't write the heavy log row ($($_.Exception.Message))")
    } finally {
        if ($lock) {
            if ($have) { try { $lock.ReleaseMutex() } catch {} }
            $lock.Dispose()
        }
    }
}

# The kill log (#1589): one row per run that was killed or died without a normal exit, for the coach to count
# the runs lost to low memory. Columns:
#   time_utc,seat,command_class,exit,run_s,free_mb_start,free_mb_end
# At %LOCALAPPDATA%\mailcrane\heavy-kills.csv (MAILCRANE_HEAVY_KILLS_FILE overrides; with MAILCRANE_HEAVY_MUTEX set
# and no override nothing is written, as for the log). At 1 MB (MAILCRANE_HEAVY_KILLS_MAX_BYTES; a value that isn't a
# number is 1 MB) it moves to heavy-kills.1.csv. A free-memory field that couldn't be read is empty, never 0.
$script:HeavyKillsHeader = 'time_utc,seat,command_class,exit,run_s,free_mb_start,free_mb_end'

function Get-HeavyKillsPath {
    if ($env:MAILCRANE_HEAVY_KILLS_FILE) { return $env:MAILCRANE_HEAVY_KILLS_FILE }
    if ($env:MAILCRANE_HEAVY_MUTEX) { return $null }
    return (Join-Path (Join-Path $env:LOCALAPPDATA 'mailcrane') 'heavy-kills.csv')
}

# Whether an exit is a kill: none at all, a negative code (Windows NTSTATUS, Ctrl-C -1073741510, -1073740791), or
# the signal codes 137 and 143. Exit 0 and ordinary failures (1, 2, ...) are not.
function Test-HeavyKillExit($ExitCode) {
    if ($null -eq $ExitCode -or "$ExitCode" -eq '') { return $true }
    $n = 0L
    if (-not [long]::TryParse("$ExitCode", [ref] $n)) { return $true }
    return ($n -lt 0 -or $n -eq 137 -or $n -eq 143)
}

# The fake free-memory file a test points MAILCRANE_HEAVY_FREE_MB_FILE at, read by every reader of it (Get-FreeMB in
# heavy.ps1, Read-HeavyFreeMB and the sampler here): opened to share reads, writes and deletes, so a test's atomic swap
# (Set-FreeMB in heavy-test-free.ps1) is never held up, and tried 5 times 50 ms apart because the swap leaves the file
# missing for an instant. A number that is 0 or less, or none after the tries, is unknown ($null): no earlier reading
# stands in for it (#2576).
function Read-HeavyFreeFile {
    for ($try = 1; $try -le 5; $try++) {
        $text = ''
        try {
            $fs = [IO.File]::Open($env:MAILCRANE_HEAVY_FREE_MB_FILE, 'Open', 'Read', 'ReadWrite, Delete')
            try { $text = "$([IO.StreamReader]::new($fs).ReadToEnd())".Trim() } finally { $fs.Dispose() }
        } catch {}
        if ($text) {
            $mb = 0
            try { $mb = [int]$text } catch {}
            if ($mb -gt 0) { return $mb }
            return $null
        }
        if ($try -lt 5) { Start-Sleep -Milliseconds 50 }
    }
    return $null
}

# Available memory in MB now, or $null when unknown (a 0 is unknown too, #1636). Read as the gate's Get-FreeMB does:
# the perf counter, 3 tries 500 ms apart (a 0 is retried), then the OS's free memory when no try gave a reading, so
# under memory pressure, when WMI is slow, the end reading is still there (review, #1589).
function Read-HeavyFreeMB {
    if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) {
        return (Read-HeavyFreeFile)
    }
    for ($try = 1; $try -le 3; $try++) {
        try {
            $perf = Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory -ErrorAction Stop
            if ($perf -and [int]$perf.AvailableMBytes -gt 0) { return [int]$perf.AvailableMBytes }
        } catch {}
        if ($try -lt 3) { Start-Sleep -Milliseconds 500 }
    }
    try {
        $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop
        if ($os -and [int]($os.FreePhysicalMemory / 1024) -gt 0) { return [int]($os.FreePhysicalMemory / 1024) }
    } catch {}
    return $null
}

# Appends one kill row. Called with the log's mutex held, after the run's heavy-log row (so once per run, by the
# run's .logged marker). A failed write is one line on stderr and never changes the run.
function Add-HeavyKillRow([DateTime] $Started, [string] $Seat, [string] $Class, $ExitCode, $RunSeconds, $FreeStart, $FreeEnd) {
    $path = $null
    try {
        $path = Get-HeavyKillsPath
        if (-not $path) { return }
        $dir = Split-Path -Parent $path
        if ($dir) { New-Item -ItemType Directory -Force $dir | Out-Null }
        $safeSeat = ($Seat -replace '[^A-Za-z0-9._-]', '_')
        $safeClass = ($Class -replace '[^A-Za-z0-9._-]', '_')
        $fields = @(
            $Started.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', [Globalization.CultureInfo]::InvariantCulture), $safeSeat, $safeClass,
            (Format-HeavyLogNumber $ExitCode), (Format-HeavyLogNumber $RunSeconds), (Format-HeavyLogNumber $FreeStart), (Format-HeavyLogNumber $FreeEnd)
        )
        $max = 1MB
        $parsed = 0L
        if ($env:MAILCRANE_HEAVY_KILLS_MAX_BYTES -and [long]::TryParse($env:MAILCRANE_HEAVY_KILLS_MAX_BYTES, [ref] $parsed) -and $parsed -gt 0) { $max = $parsed }
        if ((Test-Path -LiteralPath $path) -and (Get-Item -LiteralPath $path).Length -ge $max) {
            Move-Item -Force -LiteralPath $path -Destination ([IO.Path]::ChangeExtension($path, '1.csv'))
        }
        $text = ''
        if (-not (Test-Path -LiteralPath $path)) { $text = "$script:HeavyKillsHeader`r`n" }
        $text += ($fields -join ',') + "`r`n"
        [IO.File]::AppendAllText($path, $text, (New-Object Text.UTF8Encoding $false))
    } catch {
        [Console]::Error.WriteLine("heavy: couldn't record the kill in $path ($($_.Exception.Message))")
    }
}

# Runs $Body with the log's mutex held (same thread, so an Add-HeavyLogRow inside it takes it again at once).
# Throws when the mutex can't be had within 5 s.
function Use-HeavyLogLock([string] $LockName, [scriptblock] $Body) {
    $logLock = [System.Threading.Mutex]::new($false, "$LockName-log")
    $logHave = $false
    try {
        try { $logHave = $logLock.WaitOne(5000) } catch [System.Threading.AbandonedMutexException] { $logHave = $true }
        if (-not $logHave) { throw 'the log is locked by another writer' }
        & $Body
    } finally {
        if ($logHave) { try { $logLock.ReleaseMutex() } catch {} }
        $logLock.Dispose()
    }
}

# Marks a run as logged: it has its row. A marker beside its job record, holding the run's start time (a later
# run with the same pid has another). Called with the log's mutex held.
function Set-HeavyJobRecordLogged([string] $RecordPath, [long] $StartTicks) {
    Set-Content -Encoding ascii -LiteralPath "$RecordPath.logged" -Value "$StartTicks" -ErrorAction Stop
}

# Whether that run has its row already.
function Test-HeavyJobRecordLogged([string] $RecordPath, [long] $StartTicks) {
    try { return ((Get-Content -Raw -LiteralPath "$RecordPath.logged" -ErrorAction Stop).Trim() -eq "$StartTicks") } catch { return $false }
}

# The row of a run that something else ended (#737 review): -Cancel, -Release or the watchdog, which stopped it
# before it could write its own. From its job record, and only when the record's end is one of $Accept (the end
# this caller gave it, so a run that ended by itself, or one another stopper is logging, is left alone) and no
# row was written for the run yet.
function Add-HeavyLogRowForRecord([string] $RecordPath, [string[]] $Accept, [string] $LockName) {
    # Read before the log's mutex is taken (a slow reading never holds up other writers), and only for a kill.
    # Only on the watchdog's own path: -Release can log a killed run hours after it died, and that reading would be
    # the memory at that later moment, not the run's end.
    $freeEnd = if ($Accept.Count -eq 1 -and $Accept[0] -eq 'killed') { Read-HeavyFreeMB } else { $null }
    try {
        Use-HeavyLogLock $LockName {
            $r = Get-Content -Raw -LiteralPath $RecordPath -ErrorAction Stop | ConvertFrom-Json
            if ((Test-HeavyJobRecordLogged $RecordPath ([long]$r.pidStart)) -or $Accept -notcontains "$($r.exit)") { return }
            $end = if ($r.endedTicks) { [long]$r.endedTicks } else { [DateTime]::UtcNow.Ticks }
            $since = if ($r.sinceTicks) { [long]$r.sinceTicks } else { $end }
            $held = if ($r.heldTicks) { [long]$r.heldTicks } else { $null }
            $wait = if ($held) { ($held - $since) / 1e7 } else { ($end - $since) / 1e7 }
            $ran = if ($held) { ($end - $held) / 1e7 } else { 0 }
            # The class the run gave itself; split from its (cut) command line only for a record without one.
            $class = if ($r.class) { "$($r.class)" } else { Get-HeavyCommandClass @("$($r.command)" -split ' ') }
            Add-HeavyLogRow ([DateTime]::new($since, [DateTimeKind]::Utc)) "$($r.seat)" $class $wait $ran $null $null $null $null "$($r.exit)" $LockName
            # The watchdog's 'killed' is a kill (#1589); -Cancel and -Release are the user's own stops.
            # Only a run that held a slot: the watchdog starts before the slot, and a run killed while it waited
            # (a fleet restart) never ran, so it is not a run lost to low memory.
            if ("$($r.exit)" -eq 'killed' -and $r.heldTicks) {
                Add-HeavyKillRow ([DateTime]::new($since, [DateTimeKind]::Utc)) "$($r.seat)" $class $null $ran $r.freeMb $freeEnd
            }
            Set-HeavyJobRecordLogged $RecordPath ([long]$r.pidStart)
        }
    } catch {
        [Console]::Error.WriteLine("heavy: couldn't write the heavy log row ($($_.Exception.Message))")
    }
}

# The run's Java memory (MB): the working sets of java.exe and javaw.exe in its process tree (#737 review: never
# another seat's or an IDE's daemons). $Mine (pid -> creation ticks, the root in it) is kept from one sample to
# the next: a Gradle or Kotlin daemon outlives the client that started it, and once that client exits it can't
# be found by parent any more. A pid whose process is gone, or now has another creation time, is dropped, so a
# reused pid never brings in someone else's process; a child counts only if it started after its parent.
# The sampler runs it in its own runspace, from this text.
function Get-HeavyTreeJavaMB {
    param($All, [hashtable] $Mine, [int] $RootPid)
    $now = @{}
    foreach ($p in $All) { if ($p.CreationDate) { $now[[int]$p.ProcessId] = [long]([DateTime]$p.CreationDate).ToUniversalTime().Ticks } }
    foreach ($id in @($Mine.Keys)) {
        if ($id -ne $RootPid -and (-not $now.ContainsKey($id) -or $now[$id] -ne $Mine[$id])) { $Mine.Remove($id) }
    }
    do {
        $grew = $false
        foreach ($p in $All) {
            $id = [int]$p.ProcessId
            $parent = [int]$p.ParentProcessId
            if ($Mine.ContainsKey($id) -or -not $Mine.ContainsKey($parent) -or -not $now.ContainsKey($id)) { continue }
            if ($parent -ne $RootPid -and $now[$id] -lt $Mine[$parent]) { continue }
            $Mine[$id] = $now[$id]
            $grew = $true
        }
    } while ($grew)
    $sum = 0.0
    foreach ($p in $All) {
        if ($p.Name -match '^javaw?\.exe$' -and $Mine.ContainsKey([int]$p.ProcessId)) { $sum += [double]$p.WorkingSetSize }
    }
    return $sum / 1MB
}

# What the sampler runs, in its own runspace so it keeps going while the command blocks the script. Each
# round is one process query and one memory reading; it sleeps in short slices so a stop is seen at once.
$script:HeavySamplerBody = {
    param($State, [double] $Interval, [int] $RootPid, [string] $TreeJava, [string] $FreeFile)
    ${function:Get-HeavyTreeJavaMB} = [scriptblock]::Create($TreeJava)
    ${function:Read-HeavyFreeFile} = [scriptblock]::Create($FreeFile)
    function Read-Memory {
        if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) {
            return (Read-HeavyFreeFile)
        }
        $perf = Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory -ErrorAction SilentlyContinue
        if ($perf -and [int]$perf.AvailableMBytes -gt 0) { return [int]$perf.AvailableMBytes }
        $os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
        if ($os) { return [int]($os.FreePhysicalMemory / 1024) }
        return $null
    }
    function Read-JavaMB {
        if ($env:MAILCRANE_HEAVY_JAVA_MB_FILE) {
            try { return [double](Get-Content -Raw $env:MAILCRANE_HEAVY_JAVA_MB_FILE).Trim() } catch { return 0 }
        }
        $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Select-Object Name, ProcessId, ParentProcessId, WorkingSetSize, CreationDate)
        return (Get-HeavyTreeJavaMB $all $mine $RootPid)
    }
    $mine = @{ $RootPid = [long]0 }
    while (-not $State.stop) {
        try {
            $java = Read-JavaMB
            if ($java -gt $State.peak) { $State.peak = $java }
            $free = Read-Memory
            if ($null -ne $free -and $free -gt 0) {
                if ($null -eq $State.freeStart) { $State.freeStart = $free }
                if ($null -eq $State.freeMin -or $free -lt $State.freeMin) { $State.freeMin = $free }
            }
        } catch {}
        $until = [DateTime]::UtcNow.AddSeconds($Interval)
        while (-not $State.stop -and [DateTime]::UtcNow -lt $until) { Start-Sleep -Milliseconds 100 }
    }
}

# Starts the sampler; never throws (no sampler means empty fields). The first sample is taken at once.
function Start-HeavySampler([int] $RootPid) {
    try {
        $interval = if ($env:MAILCRANE_HEAVY_SAMPLE_SECONDS) { [double]$env:MAILCRANE_HEAVY_SAMPLE_SECONDS } else { 5 }
        $state = [hashtable]::Synchronized(@{ stop = $false; peak = 0.0; freeStart = $null; freeMin = $null })
        $rs = [runspacefactory]::CreateRunspace()
        $rs.Open()
        $ps = [powershell]::Create()
        $ps.Runspace = $rs
        $tree = (Get-Item function:Get-HeavyTreeJavaMB).ScriptBlock.ToString()
        $freeFile = (Get-Item function:Read-HeavyFreeFile).ScriptBlock.ToString()
        [void]$ps.AddScript($script:HeavySamplerBody.ToString()).AddArgument($state).AddArgument($interval).AddArgument($RootPid).AddArgument($tree).AddArgument($freeFile)
        $handle = $ps.BeginInvoke()
        return [pscustomobject]@{ State = $state; Ps = $ps; Rs = $rs; Handle = $handle }
    } catch { return $null }
}

# Stops it and returns what it saw: peak (MB), freeStart, freeMin.
function Stop-HeavySampler($Sampler) {
    if (-not $Sampler) { return [pscustomobject]@{ peak = $null; freeStart = $null; freeMin = $null } }
    try {
        $Sampler.State.stop = $true
        [void]$Sampler.Handle.AsyncWaitHandle.WaitOne(5000)
        $Sampler.Ps.Dispose()
        $Sampler.Rs.Dispose()
    } catch {}
    return [pscustomobject]@{ peak = $Sampler.State.peak; freeStart = $Sampler.State.freeStart; freeMin = $Sampler.State.freeMin }
}
