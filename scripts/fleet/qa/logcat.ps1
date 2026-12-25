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
replaced by [redacted]: Bearer, Basic and OAuth tokens, an Authorization header, password=, passwd=, secret=,
token=, api_key= and passphrase= values, an IMAP LOGIN or AUTHENTICATE line, a JWT, and any run of 32 or more
hex or base64 characters. The raw text is never written to disk. The output says how many lines it changed.
A file keeps the newest 50000 lines.

-ThreadDump first sends `kill -3` (SIGQUIT) to the debug app's pid only (through `run-as app.mailcrane.debug`, which
a debuggable build allows, then plain `kill`), waits for the runtime to write the dump to logcat, and
writes the section from `----- pid <pid> at ...` to `----- end <pid> -----` to <OutDir>/threads-<time>.txt,
redacted the same way; the log file is written after it as usual. No section found is exit 1. The app is not restarted and nothing else is signalled.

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
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z_]*\\?["'']?\s*[:=]\s*)\\?"[^"\\]*\\?"', '${1}[redacted]'),
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z_]*\\?["'']?\s*[:=]\s*)''[^'']*''', '${1}[redacted]'),
    @('(?i)([A-Za-z_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|apikey|pwd)[A-Za-z_]*\\?["'']?\s*[:=]\s*)[^\s,;&"''\\}]+', '${1}[redacted]'),
    @('(?i)(\b(?:login|authenticate\s+plain|auth\s+plain)\s+)\S+(\s+\S+)?', '${1}[redacted]'),
    @('\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]*', '[redacted]'),
    @('(?<![A-Za-z0-9+/=_-])(?=[A-Za-z0-9+/=_-]*\d)[A-Za-z0-9+/_-]{32,}={0,2}(?![A-Za-z0-9+/=_-])', '[redacted]')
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

# The lines of `logcat -d` that carry a time of the last $Minutes minutes by the device's own clock, or all of
# them when the clock can't be read.
function Select-Recent([string[]] $Lines) {
    $r = Invoke-Adb $Serial @('shell', 'date', '+%m-%d %H:%M:%S')
    $stamp = @("$($r.Out)" -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^\d\d-\d\d \d\d:\d\d:\d\d$' }) | Select-Object -First 1
    if ($r.Code -ne 0 -or -not $stamp) { [Console]::Out.WriteLine("${QaName}: the device clock could not be read: no time filter"); return $Lines }
    # Year 2024 is a leap year, so 02-29 parses; a line later than now is from the year before.
    $now = [datetime]::ParseExact("2024 $stamp", 'yyyy MM-dd HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture)
    $cutoff = $now.AddMinutes(-$Minutes)
    foreach ($l in $Lines) {
        if ($l -notmatch '^(\d\d-\d\d \d\d:\d\d:\d\d)\.\d+ ') { continue }
        try { $t = [datetime]::ParseExact("2024 $($Matches[1])", 'yyyy MM-dd HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture) } catch { continue }
        if ($t -gt $now) { $t = $t.AddYears(-1) }
        if ($t -ge $cutoff) { $l }
    }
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

# The thread dump first, so the log read after it holds the runtime's lines about it too.
if ($ThreadDump) {
    # The pid is digits, taken from pidof, and read again just before the signal: a pid that changed means the app
    # died or restarted, and nothing is signalled. run-as works on a debuggable build and reaches the app's own uid
    # only; plain kill (the adb shell user, root on some emulators) is used only when run-as says the package is not
    # debuggable, never for any other failure.
    if ((Get-DevicePid) -ne $appPid) { Write-Output "${QaName}: the pid of $QaPackage changed: no signal sent"; exit 1 }
    $before = @([regex]::Matches("$((Invoke-Adb $Serial @('logcat', '-d', '-v', 'threadtime', "--pid=$appPid")).Out)", "----- pid $appPid at ")).Count
    $k = Invoke-Adb $Serial @('shell', 'run-as', $QaPackage, 'kill', '-3', $appPid)
    if ($k.Code -ne 0 -and "$($k.Out)" -match 'not debuggable|not an application|unknown package') { $k = Invoke-Adb $Serial @('shell', 'kill', '-3', $appPid) }
    if ($k.Code -ne 0) { Write-Output "${QaName}: kill -3 $appPid failed: $(Get-Safe $k.Out)"; exit 1 }
    $section = @()
    for ($try = 0; $try -lt 10 -and $section.Count -eq 0; $try++) {
        if ($try -gt 0) { Start-Sleep -Seconds 1 }
        $r = Invoke-Adb $Serial @('logcat', '-d', '-v', 'threadtime', "--pid=$appPid")
        if ($r.Code -ne 0) { Write-Output "${QaName}: logcat failed: $(Get-Safe $r.Out)"; exit 1 }
        $inside = $false
        $section = @()
        $starts = 0
        foreach ($l in @("$($r.Out)" -split "`r?`n")) {
            if (-not $inside -and $l -match "----- pid $appPid at ") { $inside = $true; $section = @(); $starts++ }
            if ($inside) { $section += $l }
            if ($inside -and $l -match "----- end $appPid -----") { $inside = $false }
        }
        if ($inside -or $starts -le $before) { $section = @() }
    }
    if ($section.Count -eq 0) { Write-Output "${QaName}: no thread dump of pid $appPid in logcat"; $code = 1 }
    else { Write-Capture "threads-$stampName.txt" $section }
}

$logArgs = @('logcat', '-d', '-v', 'threadtime')
if ($tags.Count -gt 0) { $logArgs += @($tags | ForEach-Object { "${_}:V" }) + '*:S' } else { $logArgs += "--pid=$appPid" }
$r = Invoke-Adb $Serial $logArgs
if ($r.Code -ne 0) { Write-Output "${QaName}: logcat failed: $(Get-Safe $r.Out)"; exit 1 }
$lines = @(Select-Recent @("$($r.Out)" -split "`r?`n") | Where-Object { $_.Trim() })
if ($lines.Count -eq 0) { Write-Output "${QaName}: no log lines in the last $Minutes minute(s)"; exit 1 }
$what = if ($tags.Count -gt 0) { ($tags -join '+') } else { "pid$appPid" }
Write-Capture "logcat-$stampName-$what.txt" $lines
exit $code
