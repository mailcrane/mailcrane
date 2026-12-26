<#
.SYNOPSIS
Dumps the debug app's logcat, and optionally a thread dump, from the emulator into QA's capture folder (#2982).

.DESCRIPTION
    scripts/fleet/qa/logcat.ps1 [-Tag <tag>[,<tag>...]] [-Minutes <1-720>] [-ThreadDump] [-OutDir <folder>]
                                [-Serial <adb serial>] [-Config <emulators.json>]

After the emulator check (a phone is refused, exit 2, before anything else), it runs `logcat -d -v threadtime`
and writes the last -Minutes minutes (default 120, at most 720) to <OutDir>/logcat-<time>-<what>.txt. OutDir
defaults to .worktrees/qa-artifacts/logcat/. Without -Tag, only the debug app's own process (`logcat --pid`
of `pidof app.mailcrane.debug`) is read, and the app not running exits 1; with -Tag, only those tags (any
process), at any level. Before the file is written, anything that looks like a token or a password is
replaced by [redacted]: Bearer, Basic and OAuth tokens, an Authorization header, a Cookie, password=, passwd=,
secret=, token=, api_key= and passphrase= values (a quoted one whole, spaces and escaped quotes included), the
rest of an IMAP LOGIN or AUTHENTICATE line, credentials in a URL, a JWT, and any run of 32 or more letters,
digits, + / _ or - (a letters-only run too). The raw text is never written to disk. The output says how many lines it changed.
A file keeps the newest 50000 lines.

-ThreadDump first sends `kill -3` (SIGQUIT) to the debug app's pid only (through `run-as app.mailcrane.debug`, which
a debuggable build allows; plain `kill` only when run-as says the package is not debuggable). The runtime writes
its dump through tombstoned to a file under /data/anr, not to logcat, so the newest trace_* or anr_* file there is
read (as the adb shell user, then through run-as, then through `su 0` on a userdebug or google_apis image) and the
section from `----- pid <pid> at <time>` to `----- end <pid> -----` that is dated at or after the kill (by the
device clock) is written to <OutDir>/threads-<time>.txt, redacted the same way; the log file is written after it
as usual. When /data/anr can't be read by any of the three, or no new section is there, it says so and exits 1:
no empty file. The app is not restarted and nothing else is signalled. The adb text is read as UTF-8.

Exits 0 when every file asked for was written, 1 when the app is not running, a read failed or no thread
dump was found, 2 when the device isn't an emulator or an argument is wrong.

.PARAMETER Tag
Plain tags, letters, digits, . _ and -, up to 23 characters each, comma separated.
#>
param(
    [string] $Tag,
    [int] $Minutes = 120,
    [switch] $ThreadDump,
    [string] $OutDir,
    [string] $Serial,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/logcat'
. (Join-Path $PSScriptRoot 'common.ps1')
try { [Console]::OutputEncoding = New-Object Text.UTF8Encoding($false) } catch { $null = $_ }
$maxMinutes = 720
$maxLines = 50000
if ($Minutes -lt 1 -or $Minutes -gt $maxMinutes) { Exit-Refused "-Minutes is 1 to $maxMinutes." }
$tags = @()
if ($Tag) {
    $tags = @($Tag -split ',' | ForEach-Object { $_.Trim() })
    foreach ($t in $tags) {
        if ($t -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]{0,22}$') { Exit-Refused "-Tag '$t': a plain tag (letters, digits, . _ and -, up to 23)." }
    }
}
if (-not $OutDir) { $OutDir = Join-Path (Get-QaArtifactRoot) 'logcat' }
$Serial = Resolve-QaDevice $Serial $Config
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)

# What looks like a secret, replaced before anything is written. Longest and most specific first.
$secretPatterns = @(
    @('(?i)((?:proxy-)?authorization\s*[:=]\s*).*', '${1}[redacted]'),
    @('(?i)((?:set-)?cookie\s*:\s*).*', '${1}[redacted]'),
    @('(?i)(\b(?:bearer|basic|xoauth2|oauth)\s+)[A-Za-z0-9._~+/=-]{8,}', '${1}[redacted]'),
    @('(?i)(://[^/\s:@]+:)[^/\s@]+@', '${1}[redacted]@'),
    @('(?i)([?&](?:code|sig|signature|key|state|access_token)=)[^&\s]+', '${1}[redacted]'),
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z0-9_-]*\\?["'']?\s*[:=]\s*)\\"[^"\\]*\\"', '${1}[redacted]'),
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z0-9_-]*\\?["'']?\s*[:=]\s*)"(?:[^"\\]|\\.)*"', '${1}[redacted]'),
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z0-9_-]*\\?["'']?\s*[:=]\s*)''[^'']*''', '${1}[redacted]'),
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z0-9_-]*\\?["'']?\s*[:=]\s*)[^\s,;&"''\\}]+', '${1}[redacted]'),
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z0-9_-]*\\?["'']?\s*[:=]\s*)["''].*$', '${1}[redacted]'),
    @('((?:\b[A-Za-z]*\d[A-Za-z0-9.]*\s+(?i:login)|\bLOGIN)\s+).*', '${1}[redacted]'),
    @('(?i)(\b(?:authenticate|auth)\s+plain\s+).*', '${1}[redacted]'),
    @('\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]*', '[redacted]'),
    @('(?<![A-Za-z0-9+/=_-])[A-Za-z0-9+/_-]{32,}={0,2}(?![A-Za-z0-9+/=_-])', '[redacted]')
)
# Compiled once, with replacement strings (a script-block evaluator costs about 1 ms a call, minutes on a full dump).
$secretRegexes = @($secretPatterns | ForEach-Object { , @([regex]::new($_[0], [Text.RegularExpressions.RegexOptions]::Compiled), $_[1]) })
$script:redacted = 0
function Hide-Secrets([string[]] $Lines) {
    foreach ($line in $Lines) {
        $new = $line
        foreach ($p in $secretRegexes) { $new = $p[0].Replace($new, $p[1]) }
        if ($new -ne $line) { $script:redacted++ }
        $new
    }
}

function Get-Safe([string] $Text) { (@(Hide-Secrets @("$Text".Trim() -split "`r?`n")) -join ' ').Trim() }

function Get-DevicePid {
    $r = Invoke-Adb $Serial @('shell', 'pidof', $QaPackage)
    if ($r.Code -ne 0) { return $null }
    $first = @("$($r.Out)" -split '\s+' | Where-Object { $_ -match '^\d+$' }) | Select-Object -First 1
    return $first
}

# The device's clock as a datetime, or $null. One shell argument: adb joins its arguments with spaces, so the format
# with its space has to be quoted for the device's shell.
function Get-DeviceNow {
    $r = Invoke-Adb $Serial @('shell', "date '+%Y %m-%d %H:%M:%S'")
    $stamp = @("$($r.Out)" -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^\d{4} \d\d-\d\d \d\d:\d\d:\d\d$' }) | Select-Object -First 1
    if ($r.Code -ne 0 -or -not $stamp) { return $null }
    return [datetime]::ParseExact($stamp, 'yyyy MM-dd HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture)
}

function ConvertTo-Stamp([int] $Year, [string] $MonthDayTime) {
    try { return [datetime]::ParseExact("$Year $MonthDayTime", 'yyyy MM-dd HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture) } catch { return $null }
}

# The lines of `logcat -d` that carry a time of the last $Minutes minutes by the device's own clock, or all of
# them when the clock can't be read. A logcat line has no year: it is this year's, or last year's when that would
# be later than now.
function Select-Recent([string[]] $Lines) {
    $now = Get-DeviceNow
    if (-not $now) { [Console]::Out.WriteLine("${QaName}: the device clock could not be read: no time filter"); return $Lines }
    $cutoff = $now.AddMinutes(-$Minutes)
    foreach ($l in $Lines) {
        if ($l -notmatch '^(\d\d-\d\d \d\d:\d\d:\d\d)\.\d+ ') { continue }
        $t = ConvertTo-Stamp $now.Year $Matches[1]
        if ($t -and $t -gt $now) { $t = ConvertTo-Stamp ($now.Year - 1) $Matches[1] }
        if ($t -and $t -ge $cutoff) { $l }
    }
}

# Reads the newest trace files of /data/anr, as the shell user, then through run-as, then through su 0, and returns
# the sections of the app's pid dated at or after $Since. $script:anrReadable says whether any of the three could list it.
$script:anrReadable = $false
function Get-AnrSections([string] $Pid_, [datetime] $Since) {
    $found = @()
    foreach ($prefix in @(@(), @('run-as', $QaPackage), @('su', '0'))) {
        $ls = Invoke-Adb $Serial (@('shell') + $prefix + @('ls', '-t', '/data/anr'))
        if ($ls.Code -ne 0) { continue }
        $script:anrReadable = $true
        $names = @("$($ls.Out)" -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^(?:trace_|anr_)[A-Za-z0-9._-]*$' }) | Select-Object -First 5
        if ($names.Count -eq 0 -and "$($ls.Out)".Trim()) { continue }
        foreach ($name in $names) {
            $cat = Invoke-Adb $Serial (@('shell') + $prefix + @('cat', "/data/anr/$name"))
            if ($cat.Code -ne 0) { continue }
            $inside = $false; $section = @(); $startedAt = $null
            foreach ($l in @("$($cat.Out)" -split "`r?`n")) {
                if ($l -match "----- pid $Pid_ at (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)") {
                    $inside = $true; $section = @(); $startedAt = [datetime]::ParseExact($Matches[1], 'yyyy-MM-dd HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture)
                }
                if ($inside) { $section += $l }
                if ($inside -and $l -match "----- end $Pid_ -----") {
                    $inside = $false
                    if ($startedAt -ge $Since) { $found += , @($startedAt, $section) }
                }
            }
        }
        if ($found.Count -gt 0) { break }
    }
    if ($found.Count -eq 0) { return @() }
    $best = $found[0]
    foreach ($f in $found) { if ($f[0] -ge $best[0]) { $best = $f } }
    return $best[1]
}

function Write-Capture([string] $Name, [string[]] $Lines) {
    New-Item -ItemType Directory -Force $OutDir | Out-Null
    $path = Join-Path $OutDir $Name
    $script:redacted = 0
    if ($Lines.Count -gt $maxLines) { $Lines = @($Lines | Select-Object -Last $maxLines) }
    $clean = @(Hide-Secrets $Lines)
    [IO.File]::WriteAllText($path, ((@($clean) -join "`n") + "`n"), (New-Object Text.UTF8Encoding($false)))
    Write-Output "${QaName}: wrote $($clean.Count) line(s) to $path ($($script:redacted) changed by the redaction)"
}

$stampName = Get-Date -Format 'yyyyMMdd-HHmmss'
$code = 0
$appPid = $null
if ($tags.Count -eq 0 -or $ThreadDump) {
    $appPid = Get-DevicePid
    if (-not $appPid) { Write-Output "${QaName}: $QaPackage is not running on $Serial"; exit 1 }
}

# The thread dump first, so its file is written even when the log read after it fails.
if ($ThreadDump) {
    # The pid is digits, taken from pidof, and read again just before the signal: a pid that changed means the app
    # died or restarted, and nothing is signalled. run-as works on a debuggable build and reaches the app's own uid
    # only; plain kill (the adb shell user, root on some emulators) is used only when run-as says the package is not
    # debuggable, never for any other failure, and the pid is checked once more right before it.
    if ((Get-DevicePid) -ne $appPid) { Write-Output "${QaName}: the pid of $QaPackage changed: no signal sent"; exit 1 }
    $killedAt = Get-DeviceNow
    if (-not $killedAt) { Write-Output "${QaName}: the device clock could not be read: no signal sent"; exit 1 }
    $k = Invoke-Adb $Serial @('shell', 'run-as', $QaPackage, 'kill', '-3', $appPid) -KeepErr
    if ($k.Code -ne 0 -and "$($k.Out)" -match 'not debuggable') {
        if ((Get-DevicePid) -ne $appPid) { Write-Output "${QaName}: the pid of $QaPackage changed: no signal sent"; exit 1 }
        $k = Invoke-Adb $Serial @('shell', 'kill', '-3', $appPid) -KeepErr
    }
    if ($k.Code -ne 0) { Write-Output "${QaName}: kill -3 $appPid failed: $(Get-Safe $k.Out)"; exit 1 }
    $section = @()
    for ($try = 0; $try -lt 5 -and $section.Count -eq 0; $try++) {
        Start-Sleep -Seconds 1
        $section = @(Get-AnrSections $appPid $killedAt)
    }
    if ($section.Count -eq 0 -and -not $script:anrReadable) {
        Write-Output "${QaName}: /data/anr can't be read here (the adb shell user, run-as and su 0 were all refused): the thread dump is on the device only"
        $code = 1
    }
    elseif ($section.Count -eq 0) { Write-Output "${QaName}: no thread dump of pid $appPid in /data/anr dated after $($killedAt.ToString('yyyy-MM-dd HH:mm:ss'))"; $code = 1 }
    else { Write-Capture "threads-$stampName.txt" $section }
}

$logArgs = @('logcat', '-d', '-v', 'threadtime')
if ($tags.Count -gt 0) { $logArgs += @($tags | ForEach-Object { "${_}:V" }) + '*:S' } else { $logArgs += "--pid=$appPid" }
$r = Invoke-Adb $Serial $logArgs
if ($r.Code -ne 0) {
    # stderr isn't kept on the read itself, so its text doesn't end up in the log; the reason is asked for again.
    $why = Invoke-Adb $Serial $logArgs -KeepErr
    Write-Output "${QaName}: logcat failed: $(Get-Safe $why.Out)"; exit 1
}
$lines = @(Select-Recent @("$($r.Out)" -split "`r?`n") | Where-Object { $_.Trim() })
if ($lines.Count -eq 0) { Write-Output "${QaName}: no log lines in the last $Minutes minute(s)"; exit 1 }
$what = if ($tags.Count -gt 0) { ($tags -join '+') } else { "pid$appPid" }
Write-Capture "logcat-$stampName-$what.txt" $lines
exit $code
