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
released (-Release). A field that couldn't be known (a cancelled run's peak, say) is empty.
Rows are appended under a short named mutex, so the runs that write (the holder after its run, a waiter that
gave up, -Cancel, -Release or the watchdog for a run they ended) never interleave. Each run gets exactly one row:
whoever writes it marks the run's job record `logged` under that mutex, and no one writes a row for a record
already marked.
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

# Marks a job record as logged: its run has its row. Called with the log's mutex held.
function Set-HeavyJobRecordLogged([string] $RecordPath) {
    $r = Get-Content -Raw -LiteralPath $RecordPath -ErrorAction Stop | ConvertFrom-Json
    $r | Add-Member -NotePropertyName logged -NotePropertyValue $true -Force
    $r | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $RecordPath -ErrorAction Stop
}

# The row of a run that something else ended (#737 review): -Cancel, -Release or the watchdog, which stopped it
# before it could write its own. From its job record, and only when the record's end is one of $Accept (the end
# this caller gave it, so a run that ended by itself, or one another stopper is logging, is left alone) and no
# row was written for the run yet.
function Add-HeavyLogRowForRecord([string] $RecordPath, [string[]] $Accept, [string] $LockName) {
    try {
        Use-HeavyLogLock $LockName {
            $r = Get-Content -Raw -LiteralPath $RecordPath -ErrorAction Stop | ConvertFrom-Json
            if ($r.logged -or $Accept -notcontains "$($r.exit)") { return }
            $end = if ($r.endedTicks) { [long]$r.endedTicks } else { [DateTime]::UtcNow.Ticks }
            $since = if ($r.sinceTicks) { [long]$r.sinceTicks } else { $end }
            $held = if ($r.heldTicks) { [long]$r.heldTicks } else { $null }
            $wait = if ($held) { ($held - $since) / 1e7 } else { ($end - $since) / 1e7 }
            $ran = if ($held) { ($end - $held) / 1e7 } else { 0 }
            Add-HeavyLogRow ([DateTime]::new($since, [DateTimeKind]::Utc)) "$($r.seat)" (Get-HeavyCommandClass @("$($r.command)" -split ' ')) $wait $ran $null $null $null $null "$($r.exit)" $LockName
            Set-HeavyJobRecordLogged $RecordPath
        }
    } catch {
        [Console]::Error.WriteLine("heavy: couldn't write the heavy log row ($($_.Exception.Message))")
    }
}

# The run's Java memory (MB): the working sets of java.exe and javaw.exe in its process tree (#737 review: never
# another seat's or an IDE's daemons). $Mine (pid -> $true, the root in it) is kept from one sample to the next: a
# Gradle or Kotlin daemon outlives the client that started it, and once that client exits it can't be found by
# parent any more. The sampler runs it in its own runspace, from this text.
function Get-HeavyTreeJavaMB {
    param($All, [hashtable] $Mine)
    do {
        $grew = $false
        foreach ($p in $All) {
            if ($Mine.ContainsKey([int]$p.ParentProcessId) -and -not $Mine.ContainsKey([int]$p.ProcessId)) { $Mine[[int]$p.ProcessId] = $true; $grew = $true }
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
    param($State, [double] $Interval, [int] $RootPid, [string] $TreeJava)
    ${function:Get-HeavyTreeJavaMB} = [scriptblock]::Create($TreeJava)
    function Read-Memory {
        if ($env:MAILCRANE_HEAVY_FREE_MB_FILE) {
            try { return [int](Get-Content -Raw $env:MAILCRANE_HEAVY_FREE_MB_FILE).Trim() } catch { return $null }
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
        $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Select-Object Name, ProcessId, ParentProcessId, WorkingSetSize)
        return (Get-HeavyTreeJavaMB $all $mine)
    }
    $mine = @{ $RootPid = $true }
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
        [void]$ps.AddScript($script:HeavySamplerBody.ToString()).AddArgument($state).AddArgument($interval).AddArgument($RootPid).AddArgument($tree)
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
