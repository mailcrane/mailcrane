<#
.SYNOPSIS
Reboots the emulator, forces Doze, whitelists the debug app and reads its notification and service state, for #53 Part A (#3044).

.DESCRIPTION
    scripts/fleet/qa/device-state.ps1 -Reboot [-BootTimeoutSec <n>] [-AppWaitSec <n>]
    scripts/fleet/qa/device-state.ps1 -Idle Force|Unforce
    scripts/fleet/qa/device-state.ps1 -Whitelist Add|Remove
    scripts/fleet/qa/device-state.ps1 -Dump Notification|Services
                                      [-Serial <adb serial>] [-Config <emulators.json>]

Exactly one of -Reboot, -Idle, -Whitelist and -Dump per run, checked (exit 2) before any adb call. After that
the emulator check runs first, as in the other qa/ helpers: a phone is refused (exit 2) before anything is
changed. Every adb call carries the serial the check returned. The only package named is the debug app, app.mailcrane.debug

-Reboot: `adb reboot`, then waits (up to -BootTimeoutSec, default 240) for the device to come back with a new
boot id (/proc/sys/kernel/random/boot_id, so the old session shutting down doesn't count; a host:port serial is
connected again) and for sys.boot_completed to be 1, then (up to -AppWaitSec, default 90) for the debug app's process to exist again, which
is what "the push service came back" means after a reboot. Exit 0 when both happened, 1 when boot did not finish
in time (nothing else was tried) or the app process did not return (the device is up; the output says so).

-Idle Force: `dumpsys deviceidle force-idle` (deep idle), then prints `deviceidle get deep` and `get light`, and
exits 1 unless the deep state is IDLE (after Unforce: ACTIVE).
-Idle Unforce: `dumpsys deviceidle unforce`, the same readback. Unforce also after a failed run: a forced idle
state outlives the script.

-Whitelist Add|Remove: `dumpsys deviceidle whitelist +app.mailcrane.debug` or `-app.mailcrane.debug`, only
that package, then reads the whitelist back and exits 1 when the package is not in it after Add or still in it
after Remove. Remove puts the device back to the default.

-Dump Notification: `dumpsys notification`, cut to the NotificationRecord blocks and lines that name the debug
app. -Dump Services: `dumpsys activity services app.mailcrane.debug` (the foreground-service and bound-service
state of the app; what dumpsys itself lists for that package, not cut further). Both print to the output, at most 500 lines, after redaction: tokens, passwords, cookies and
credentials in URLs, JWTs and long key-like runs are replaced by [redacted], and a notification's content is hidden:
under each record of the app only metadata lines (uid, channel, importance, flags, intents) are kept, never the extras,
which can hold a mail's subject or body over several lines. The
patterns are the ones of qa/logcat.ps1 (#2984). Read only: nothing on the device changes.

Network loss: this script has no switch for it. Airplane mode does not cut dev-mail, which the emulator reaches
over loopback (adb reverse); stop and start dev-mail instead, with `<trusted>/emu.ps1 dev-mail stop` and
`<trusted>/emu.ps1 dev-mail start`, which QA already runs without a prompt (docs/fleet.md, #1950). There is no
qa/dev-mail.ps1.

Exit 0 when the step worked, 1 when it ran and failed or its readback was not as expected, 2 when the device
isn't an emulator or an argument is wrong.

.PARAMETER Idle
Force or Unforce.
.PARAMETER Whitelist
Add or Remove.
.PARAMETER Dump
Notification or Services.
#>
param(
    [switch] $Reboot,
    [string] $Idle,
    [string] $Whitelist,
    [string] $Dump,
    [int] $BootTimeoutSec = 240,
    [int] $AppWaitSec = 90,
    [string] $Serial,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/device-state'
. (Join-Path $PSScriptRoot 'common.ps1')
$maxLines = 500
$chosen = @(@($Reboot.IsPresent, [bool]$Idle, [bool]$Whitelist, [bool]$Dump) | Where-Object { $_ })
if ($chosen.Count -ne 1) { Exit-Refused 'give exactly one of -Reboot, -Idle Force|Unforce, -Whitelist Add|Remove, -Dump Notification|Services.' }
if ($Idle -and $Idle -notin 'Force', 'Unforce') { Exit-Refused "-Idle is Force or Unforce, not '$Idle'." }
if ($Whitelist -and $Whitelist -notin 'Add', 'Remove') { Exit-Refused "-Whitelist is Add or Remove, not '$Whitelist'." }
if ($Dump -and $Dump -notin 'Notification', 'Services') { Exit-Refused "-Dump is Notification or Services, not '$Dump'." }
if ($BootTimeoutSec -lt 10 -or $BootTimeoutSec -gt 900) { Exit-Refused '-BootTimeoutSec is 10 to 900.' }
if ($AppWaitSec -lt 0 -or $AppWaitSec -gt 600) { Exit-Refused '-AppWaitSec is 0 to 600.' }
$Serial = Resolve-QaDevice $Serial $Config
try { [Console]::OutputEncoding = New-Object Text.UTF8Encoding($false) } catch { $null = $_ }
$pollMs = 2000
if ($env:QA_POLL_MS -match '^\d+$') { $pollMs = [int]$env:QA_POLL_MS }

# Same patterns as qa/logcat.ps1 (#2984), plus a notification's own title and text extras. Longest and most specific first.
$secretPatterns = @(
    @('(?i)(android\.(?:title|text|bigText|subText|summaryText|infoText|textLines|conversationTitle|messages|template)(?:\.big)?\s*[=:]\s*).*', '${1}[redacted]'),
    @('(?i)(tickerText\s*=\s*).*', '${1}[redacted]'),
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
$secretRegexes = @($secretPatterns | ForEach-Object { , @([regex]::new($_[0]), $_[1]) })
function Hide-Secrets([string[]] $Lines) {
    foreach ($line in $Lines) {
        $new = $line
        foreach ($p in $secretRegexes) { $new = $p[0].Replace($new, $p[1]) }
        $new
    }
}
function Get-Safe([string] $Text) { (@(Hide-Secrets @("$Text".Trim() -split "`r?`n")) -join ' ').Trim() }
function Write-Safe([string] $Text) { foreach ($l in @(Hide-Secrets @("$Text".Trim() -split "`r?`n"))) { [Console]::Out.WriteLine($l) } }

function Get-DevicePid {
    $r = Invoke-Adb $Serial @('shell', 'pidof', $QaPackage)
    if ($r.Code -ne 0) { return $null }
    return (@("$($r.Out)" -split '\s+' | Where-Object { $_ -match '^\d+$' }) | Select-Object -First 1)
}
function Test-BootDone {
    if (-not (Test-DeviceState $Serial)) { return $false }
    $r = Invoke-Adb $Serial @('shell', 'getprop', 'sys.boot_completed')
    return ($r.Code -eq 0 -and "$($r.Out)".Trim() -eq '1')
}
# The dumpsys block of the debug app's notifications: a NotificationRecord line naming the package and the deeper
# indented lines under it, plus any other line that names the package. Under a record only an allowlist of
# metadata lines is kept: everything else (the extras, with a mail's subject, text lines and messages, over
# several lines) is dropped and counted, because a line-by-line redaction can't know which lines continue a text.
$script:hidden = 0
function Select-AppNotifications([string[]] $Lines) {
    $inRecord = $false; $indent = 0
    foreach ($l in $Lines) {
        $cur = $l.Length - $l.TrimStart().Length
        if ($inRecord -and $l.Trim() -and $cur -gt $indent) {
            if ($l -match '^\s*(?:uid|userId|opPkg|flags|pri|vis|category|channel|importance|groupKey|sortKey|number|foregroundServiceTypes?|fullscreenIntent|contentIntent|deleteIntent|actions)=') { $l } else { $script:hidden++ }
            continue
        }
        $inRecord = $false
        if ($l -match 'NotificationRecord\(' -and $l.Contains($QaPackage)) { $inRecord = $true; $indent = $cur; $l }
        elseif ($l.Contains($QaPackage)) { $l }
    }
}

if ($Reboot) {
    $bootId0 = "$((Invoke-Adb $Serial @('shell', 'cat', '/proc/sys/kernel/random/boot_id')).Out)".Trim()
    $r = Invoke-Adb $Serial @('reboot') -KeepErr
    if ($r.Code -ne 0) { [Console]::Out.WriteLine("${QaName}: adb reboot failed: $(Get-Safe $r.Out)"); exit 1 }
    [Console]::Out.WriteLine("${QaName}: rebooting $Serial")
    Start-Sleep -Milliseconds $pollMs
    $deadline = (Get-Date).AddSeconds($BootTimeoutSec)
    $up = $false
    while ((Get-Date) -lt $deadline) {
        # A device attached by host:port is dropped by the reboot and has to be connected again.
        if ($Serial.Contains(':') -and -not (Test-DeviceState $Serial)) { Invoke-Native $adbExe @('connect', $Serial) | Out-Null }
        # The old session answers for a few seconds while it shuts down: a boot counts only when the boot id changed.
        if (Test-BootDone) {
            $id = "$((Invoke-Adb $Serial @('shell', 'cat', '/proc/sys/kernel/random/boot_id')).Out)".Trim()
            if (-not $bootId0 -or ($id -and $id -ne $bootId0)) { $up = $true; break }
        }
        Start-Sleep -Milliseconds $pollMs
    }
    if (-not $up) { [Console]::Out.WriteLine("${QaName}: $Serial did not finish booting in $BootTimeoutSec s (sys.boot_completed)"); exit 1 }
    [Console]::Out.WriteLine("${QaName}: $Serial booted (sys.boot_completed=1)")
    $deadline = (Get-Date).AddSeconds($AppWaitSec)
    $appPid = Get-DevicePid
    while (-not $appPid -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds $pollMs; $appPid = Get-DevicePid }
    if (-not $appPid) { [Console]::Out.WriteLine("${QaName}: $QaPackage has no process $AppWaitSec s after boot: the push service did not come back"); exit 1 }
    [Console]::Out.WriteLine("${QaName}: $QaPackage is running again (pid $appPid)")
    exit 0
}

if ($Idle) {
    $verb = if ($Idle -eq 'Force') { 'force-idle' } else { 'unforce' }
    $r = Invoke-Adb $Serial @('shell', 'dumpsys', 'deviceidle', $verb) -KeepErr
    if ($r.Code -ne 0) { [Console]::Out.WriteLine("${QaName}: dumpsys deviceidle $verb failed: $(Get-Safe $r.Out)"); exit 1 }
    Write-Safe $r.Out
    $deep = $null
    foreach ($mode in 'deep', 'light') {
        $g = Invoke-Adb $Serial @('shell', 'dumpsys', 'deviceidle', 'get', $mode)
        $state = Get-Safe $g.Out
        if ($mode -eq 'deep') { $deep = if ($g.Code -eq 0) { $state } else { $null } }
        [Console]::Out.WriteLine("${QaName}: $mode idle state: $state")
    }
    $want = if ($Idle -eq 'Force') { 'IDLE' } else { 'ACTIVE' }
    if ($deep -ne $want) { [Console]::Out.WriteLine("${QaName}: after $Idle the deep idle state is '$deep', not $want"); exit 1 }
    exit 0
}

if ($Whitelist) {
    $sign = if ($Whitelist -eq 'Add') { '+' } else { '-' }
    $r = Invoke-Adb $Serial @('shell', 'dumpsys', 'deviceidle', 'whitelist', "$sign$QaPackage") -KeepErr
    if ($r.Code -ne 0) { [Console]::Out.WriteLine("${QaName}: whitelist $Whitelist failed: $(Get-Safe $r.Out)"); exit 1 }
    $l = Invoke-Adb $Serial @('shell', 'dumpsys', 'deviceidle', 'whitelist')
    $present = ($l.Code -eq 0 -and @("$($l.Out)" -split "`n" | Where-Object { $_.Contains($QaPackage) }).Count -gt 0)
    $want = ($Whitelist -eq 'Add')
    if ($l.Code -ne 0 -or $present -ne $want) {
        [Console]::Out.WriteLine("${QaName}: after $Whitelist, $QaPackage is $(if ($present) { 'still' } else { 'not' }) in the whitelist")
        exit 1
    }
    [Console]::Out.WriteLine("${QaName}: $QaPackage $(if ($want) { 'is now in' } else { 'is no longer in' }) the Doze whitelist")
    exit 0
}

$cmd = if ($Dump -eq 'Notification') { @('shell', 'dumpsys', 'notification') } else { @('shell', 'dumpsys', 'activity', 'services', $QaPackage) }
$r = Invoke-Adb $Serial $cmd -KeepErr
if ($r.Code -ne 0) { [Console]::Out.WriteLine("${QaName}: dumpsys $($Dump.ToLower()) failed: $(Get-Safe $r.Out)"); exit 1 }
$lines = @("$($r.Out)" -split "`r?`n")
if ($Dump -eq 'Notification') { $lines = @(Select-AppNotifications $lines); if ($script:hidden -gt 0) { $lines += "(${QaName}: $($script:hidden) content lines under the records hidden)" } }
else { $lines = @($lines | Where-Object { $_.Trim() }) }
if ($lines.Count -eq 0) { [Console]::Out.WriteLine("${QaName}: no $($Dump.ToLower()) lines for $QaPackage on $Serial"); exit 0 }
$shown = @(Hide-Secrets $lines | Select-Object -First $maxLines)
foreach ($l in $shown) { [Console]::Out.WriteLine($l) }
if ($lines.Count -gt $maxLines) { [Console]::Out.WriteLine("${QaName}: output cut at $maxLines of $($lines.Count) lines") }
exit 0
