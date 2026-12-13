<#
.SYNOPSIS
Lists each fleet seat's Claude Code process with its memory, and flags the seats to restart (#723, #474
rule 92): over -ThresholdMB, or growing over -GrowthMBPerHour since the last run.

.DESCRIPTION
A seat is found by its command line, which start-fleet.ps1 gives every seat (`claude … -n mailbot.<seat>`),
never by process name alone, so a Claude Code window the maintainer opened by hand is never listed or
touched. Memory is the process's working set. Free memory is the system's available memory.

Each run saves the seats' numbers in .worktrees/seat-memory.json, so the next run can say how fast each
seat grows (MB an hour).

Every seat in -Expected that isn't running is printed as MISSING, with when it was last seen (its last
entry in the state file, which a missing seat keeps), never quietly left out (#951, rule 119). A missing
seat doesn't change the exit code.

The functions are shared with start-fleet.ps1 -Restart (dot-source with $env:MAILCRANE_SEAT_MEMORY_LIB=1).
For the tests, -ProcessFile is a JSON list shaped like Win32_Process (ProcessId, ParentProcessId, Name,
CommandLine, WorkingSetSize), -FreeMB the free memory to assume, -StateFile the state file and -Now the
time.

Context (#1090): a seat's latest transcript (the newest <SessionRoot>/*mailcrane*/*.jsonl whose first records name
`mailbot.<seat>`) says how many tokens its last turn sent: input plus cache-creation plus cache-read. Over -ContextTokens (300000)
the seat is flagged RESTART as well, for the lead's next merge boundary: a context that big makes every turn
cost its whole size again. -SessionRoot defaults to ~/.claude/projects; with -ProcessFile and no -SessionRoot
(the tests) no transcript is read. A seat with no transcript just shows no context.

Exit codes: 0 nothing to restart, 1 at least one seat flagged, 2 an error.

.EXAMPLE
scripts/fleet/seat-memory.ps1
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [double] $ThresholdMB = 600,
    [double] $GrowthMBPerHour = 100,
    [double] $ContextTokens = 300000,
    [string] $SessionRoot,
    [string] $ProcessFile,
    [double] $FreeMB = -1,
    [string] $StateFile,
    [string] $Now,
    # The seats that should be running (#951): each one that isn't is printed as MISSING. The four always-on seats (#1234, #1289);
    # dev2, dev3, spec, docs and coach start on demand, so their absence is normal.
    [string[]] $Expected = @('lead', 'dev1', 'review', 'qa')
)

# The processes to look at: Win32_Process, or a test file.
function Get-FleetProcessList([string] $File) {
    if ($File) { return @(Get-Content -Raw -LiteralPath $File | ConvertFrom-Json | ForEach-Object { $_ }) }
    return @(Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, CommandLine, WorkingSetSize)
}

# Each seat's Claude Code process: the one whose command line names `-n mailbot.<seat>`.
function Get-SeatProcesses($Processes) {
    foreach ($p in @($Processes)) {
        $cmd = "$($p.CommandLine)"
        if ($cmd -notmatch '(?i)\bclaude\b') { continue }
        $m = [regex]::Match($cmd, "(?:^|\s)-n\s+'?""?mailbot\.([a-z0-9]+)")
        if (-not $m.Success) { continue }
        [pscustomobject]@{
            seat = $m.Groups[1].Value; pid = [int]$p.ProcessId; parent = [int]$p.ParentProcessId
            mb = [math]::Round([double]$p.WorkingSetSize / 1MB, 0)
        }
    }
}

# The tokens a seat's latest turn read (input + cache creation + cache read, #1090), from its newest transcript under $Root, or
# $null when there is none. A seat's sessions share its name (every launch starts a new one), so the newest
# by last write is the current one. The name is in the first records; the usage is in the last 2 MB.
function Get-SeatContextTokens([string] $Root, [string] $Seat) {
    if (-not $Root -or -not (Test-Path -LiteralPath $Root)) { return $null }
    $needle = '"customTitle":"mailbot.' + $Seat + '"'
    # All project folders together (worktree seats have their own), newest first.
    $files = @(Get-ChildItem -LiteralPath $Root -Directory -Filter '*mailcrane*' -ErrorAction SilentlyContinue | ForEach-Object {
            Get-ChildItem -LiteralPath $_.FullName -Filter '*.jsonl' -File -ErrorAction SilentlyContinue } | Sort-Object LastWriteTimeUtc -Descending)
    foreach ($f in $files) {
        foreach ($once in 1) {
            try {
                $named = $false
                # Opened shared for writing: the seat's own process holds its live transcript.
                $stream = [IO.File]::Open($f.FullName, 'Open', 'Read', 'ReadWrite')
                try {
                    $reader = New-Object IO.StreamReader($stream, [Text.Encoding]::UTF8, $false, 4096, $true)
                    for ($i = 0; $i -lt 40 -and -not $reader.EndOfStream; $i++) { if ($reader.ReadLine().Contains($needle)) { $named = $true; break } }
                    if (-not $named) { continue }
                    $take = [int][Math]::Min($stream.Length, 2MB)
                    $null = $stream.Seek(-$take, 'End')
                    $buf = New-Object byte[] $take
                    $got = $stream.Read($buf, 0, $take)
                    $text = [Text.Encoding]::UTF8.GetString($buf, 0, $got)
                } finally { $stream.Dispose() }
                # The seat's own last turn: not a sub-agent (sidechain) line, not an all-zero synthetic one.
                $total = $null
                foreach ($line in $text.Split("`n")) {
                    if ($line.Contains('"isSidechain":true')) { continue }
                    $m = [regex]::Match($line, '"input_tokens":(\d+)(?:[^}]*?"cache_creation_input_tokens":(\d+))?[^}]*?"cache_read_input_tokens":(\d+)')
                    if (-not $m.Success) { continue }
                    $sum = [double]$m.Groups[1].Value + [double]$(if ($m.Groups[2].Success) { $m.Groups[2].Value } else { 0 }) + [double]$m.Groups[3].Value
                    if ($sum -gt 0) { $total = $sum }
                }
                return $total
            } catch { continue }
        }
    }
    return $null
}

# The expected seats with no running process (#951), in -Expected's order.
function Get-MissingSeats($Processes, [string[]] $Expected) {
    $running = @(Get-SeatProcesses $Processes | ForEach-Object { $_.seat })
    return , @($Expected | Where-Object { $_ -and $running -notcontains $_ })
}

# When a seat was last seen running, from seat-memory's state file, as UTC, or $null.
function Get-SeatLastSeen([string] $StateFile, [string] $Seat) {
    if (-not $StateFile -or -not (Test-Path -LiteralPath $StateFile)) { return $null }
    try {
        $entry = (Get-Content -Raw -LiteralPath $StateFile | ConvertFrom-Json).$Seat
        if ($entry -and $entry.time) { return ([datetime]$entry.time).ToUniversalTime() }
    } catch {
        # Unknown, not an error: a missing seat just shows no last-seen time. Said once per run (#1289).
        if (-not $script:lastSeenWarned) {
            $script:lastSeenWarned = $true
            Write-Warning "seat-memory: the state file $StateFile can't be read ($($_.Exception.Message)); last-seen times are unknown."
        }
    }
    return $null
}

# Whether a PowerShell command line is the window start-fleet.ps1 opened for $Seat: `-NoExit
# -EncodedCommand <base64>` whose script sets `$env:DEV_SYNC_SEAT = '<seat>'`. A terminal the maintainer
# opened by hand never matches, so it's never closed (review's finding on #783).
function Test-StartFleetWindow([string] $CommandLine, [string] $Seat) {
    $m = [regex]::Match($CommandLine, '(?i)-NoExit\s+-EncodedCommand\s+([A-Za-z0-9+/=]+)')
    if (-not $m.Success) { return $false }
    try { $script = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($m.Groups[1].Value)) } catch { return $false }
    return $script.Contains("`$env:DEV_SYNC_SEAT = '$Seat'")
}

# The window to close for a seat: the PowerShell process start-fleet opened, which is the parent of the
# seat's claude process. $null when the seat isn't running, or its parent isn't start-fleet's window.
function Find-SeatWindow($Processes, [string] $Seat) {
    $seatProc = @(Get-SeatProcesses $Processes | Where-Object { $_.seat -eq $Seat })
    if ($seatProc.Count -ne 1) { return $null }
    $parent = @($Processes | Where-Object { [int]$_.ProcessId -eq $seatProc[0].parent })
    if ($parent.Count -ne 1 -or "$($parent[0].Name)" -notmatch '(?i)^(powershell|pwsh)(\.exe)?$') { return $null }
    if (-not (Test-StartFleetWindow "$($parent[0].CommandLine)" $Seat)) { return $null }
    return [pscustomobject]@{ seat = $Seat; window = [int]$parent[0].ProcessId; claude = $seatProc[0].pid }
}

# Why a restart must not happen now, or $null when it may.
function Get-RestartRefusal([string] $Seat, [bool] $Confirmed, $Window, [string[]] $HeavyHolder) {
    if ($Seat -eq 'lead') { return "the lead doesn't restart itself: the maintainer restarts the lead's window by hand" }
    if (-not $Confirmed) { return "add -Confirm once mailbot.$Seat has said 'ready to restart' (work pushed, board task current, no heavy job)" }
    if (-not $Window) { return "mailbot.$Seat isn't running as a start-fleet window (no claude process with '-n mailbot.$Seat' under a PowerShell window)" }
    # heavy.ps1's lock names the seat as DEV_SYNC_SEAT has it ('dev1'); 'mailbot.dev1' is accepted too (#984's review).
    if (@($HeavyHolder | Where-Object { $_ -in @($Seat, "mailbot.$Seat") }).Count -gt 0) { return "mailbot.$Seat holds the heavy-job mutex: wait for its job to end (or heavy.ps1 -Cancel from that seat)" }
    return $null
}

# The seat(s) named in heavy.ps1's lock files (slot 1 and slot 2), or none. Each seat once.
function Get-HeavyHolder {
    $seats = @()
    foreach ($leaf in 'heavy.lock', 'heavy-2.lock') {
        $lock = Join-Path $env:LOCALAPPDATA "mailcrane\$leaf"
        if (-not (Test-Path -LiteralPath $lock)) { continue }
        try { $seats += "$((Get-Content -Raw -LiteralPath $lock | ConvertFrom-Json).seat)" } catch { }
    }
    return @($seats | Where-Object { $_ } | Select-Object -Unique)
}

if ($env:MAILCRANE_SEAT_MEMORY_LIB -eq '1') { return }

# --- Report ---
$time = if ($Now) { [datetime]::Parse($Now, [Globalization.CultureInfo]::InvariantCulture).ToUniversalTime() } else { [datetime]::UtcNow }
if (-not $StateFile) {
    $common = & git rev-parse --path-format=absolute --git-common-dir 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $common) { Write-Output 'seat-memory: error: run this inside the mailcrane repository.'; exit 2 }
    $StateFile = Join-Path (Split-Path ($common -replace '/', '\') -Parent) '.worktrees\seat-memory.json'
}
$previous = @{}
if (Test-Path -LiteralPath $StateFile) {
    try { (Get-Content -Raw -LiteralPath $StateFile | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $previous[$_.Name] = $_.Value } } catch {
        # An unreadable file is the same as no earlier run: no growth rates this time, and the file is rewritten below (#1289).
        Write-Output "seat-memory: warning: the state file $StateFile can't be read ($($_.Exception.Message)); growth is unknown this run."
    }
}

# -Expected 'a,b' from powershell.exe -File arrives as one string (#811's lesson): split it.
$Expected = @($Expected | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$processList = Get-FleetProcessList $ProcessFile
$seats = @(Get-SeatProcesses $processList | Sort-Object mb -Descending)
$free = if ($FreeMB -ge 0) { $FreeMB } else { [math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB, 0) }

# Transcripts: the default root when asked for no root and not under test (a process file is the tests').
$root = if ($SessionRoot) { $SessionRoot } elseif (-not $ProcessFile) { Join-Path $HOME '.claude\projects' } else { $null }
$flagged = 0
$state = [ordered]@{}
Write-Output ('seat-memory: {0:n0} MB free; restart over {1} MB or growing over {2} MB/h' -f $free, $ThresholdMB, $GrowthMBPerHour)
foreach ($s in $seats) {
    $growth = ''
    $rate = $null
    $p = $previous["$($s.seat)"]
    if ($p -and $p.time) {
        $hours = ($time - ([datetime]$p.time).ToUniversalTime()).TotalHours
        if ($hours -gt 0.05) { $rate = ($s.mb - [double]$p.mb) / $hours; $growth = ('{0:+0;-0} MB/h' -f $rate) }
    }
    $why = @()
    if ($s.mb -gt $ThresholdMB) { $why += "over $ThresholdMB MB" }
    if ($null -ne $rate -and $rate -gt $GrowthMBPerHour) { $why += "growing over $GrowthMBPerHour MB/h" }
    $ctx = Get-SeatContextTokens $root "$($s.seat)"
    $ctxText = ''
    if ($null -ne $ctx) {
        $ctxText = '{0:n0}k tokens' -f [math]::Round($ctx / 1000, 0)
        if ($ctx -gt $ContextTokens) { $why += ('context {0:n0}k tokens, over {1:n0}k' -f [math]::Round($ctx / 1000, 0), [math]::Round($ContextTokens / 1000, 0)) }
    }
    $flag = if ($why.Count -gt 0) { $flagged++; "RESTART ($($why -join ', '))" } else { '' }
    Write-Output ('  mailbot.{0,-8} {1,6:n0} MB  {2,-12} {3,-13} {4}' -f $s.seat, $s.mb, $growth, $ctxText, $flag).TrimEnd()
    $state["$($s.seat)"] = [ordered]@{ mb = $s.mb; time = $time.ToString('o') }
}
if ($seats.Count -eq 0) { Write-Output '  no fleet seats running' }
foreach ($m in (Get-MissingSeats $processList $Expected)) {
    $seen = Get-SeatLastSeen $StateFile $m
    $when = if ($seen) { "last seen $($seen.ToString('HH:mm')) UTC $($seen.ToString('yyyy-MM-dd'))" } else { 'not seen by seat-memory before' }
    Write-Output ('  mailbot.{0,-8} MISSING ({1})' -f $m, $when)
}
# Keep the last entry of every seat not seen this run, expected or not (dev2, spec, ... start on demand), so
# "last seen" survives the next runs.
foreach ($k in @($previous.Keys)) { if (-not $state.Contains($k)) { $state[$k] = $previous[$k] } }
try { $state | ConvertTo-Json | Set-Content -LiteralPath $StateFile -Encoding utf8 } catch { Write-Output "seat-memory: couldn't save $StateFile" }
if ($flagged -gt 0) { exit 1 }
exit 0
