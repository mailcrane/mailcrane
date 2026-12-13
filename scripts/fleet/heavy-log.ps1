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
Outcomes: ok, failed, cancelled, timed-out-waiting, memory-gate, and refused (a disk or stress refusal).
A field that couldn't be known (a cancelled run's peak, say) is empty.
Rows are appended under a short named mutex, so the runs that write (the holder after its run, a waiter that
gave up, -Cancel for a run it stopped) never interleave.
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

# What the sampler runs, in its own runspace so it keeps going while the command blocks the script. Each
# round is one process query and one memory reading; it sleeps in short slices so a stop is seen at once.
$script:HeavySamplerBody = {
    param($State, [double] $Interval, [int] $RootPid)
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
        $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Select-Object Name, ProcessId, ParentProcessId, WorkingSetSize, CommandLine)
        # The run's descendants, and Gradle's and Kotlin's daemons, which outlive the process that started them.
        $mine = @{ $RootPid = $true }
        do {
            $grew = $false
            foreach ($p in $all) {
                if ($mine.ContainsKey([int]$p.ParentProcessId) -and -not $mine.ContainsKey([int]$p.ProcessId)) { $mine[[int]$p.ProcessId] = $true; $grew = $true }
            }
        } while ($grew)
        $sum = 0.0
        foreach ($p in $all) {
            if ($p.Name -notmatch '^javaw?\.exe$') { continue }
            if ($mine.ContainsKey([int]$p.ProcessId) -or "$($p.CommandLine)" -match 'GradleDaemon|KotlinCompileDaemon') { $sum += [double]$p.WorkingSetSize }
        }
        return $sum / 1MB
    }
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
        [void]$ps.AddScript($script:HeavySamplerBody.ToString()).AddArgument($state).AddArgument($interval).AddArgument($RootPid)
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
