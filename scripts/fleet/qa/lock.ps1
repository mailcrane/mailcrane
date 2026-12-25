<#
.SYNOPSIS
Sets or clears the emulator's screen-lock PIN, for QA recipes that need a locked screen (#2819).

.DESCRIPTION
    scripts/fleet/qa/lock.ps1 -Set   [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/lock.ps1 -Clear [-Serial <adb serial>] [-Config <emulators.json>]

After the emulator check (common.ps1: a phone is refused with exit 2 before any other call), -Set runs
`adb shell locksettings set-pin --old 1234 1234`, then `set-pin 1234` if that fails, and -Clear runs `adb shell locksettings clear --old 1234`. The PIN is
fixed at 1234 and is not a parameter: it protects nothing, it is a test state, and only an emulator is touched.
-Set tries `--old 1234` first (a device that already has the PIN), then the plain call (a device with none); the run
fails if the device has another PIN. -Clear on a device with no PIN is not an error (exit 0, it says so).
Exactly one of -Set and -Clear. Exit 0: the state asked for is in place. Exit 1: the lock command failed.
Exit 2: refused (not an emulator, offline, both or neither switch).
#>
param([switch] $Set, [switch] $Clear, [string] $Serial, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/lock'
. (Join-Path $PSScriptRoot 'common.ps1')
if ($Set -eq $Clear) { Exit-Refused 'give exactly one of -Set and -Clear.' }
$Serial = Resolve-QaDevice $Serial $Config
$Pin = '1234'
if ($Set) {
    # With --old first: on a device that already has the PIN that is the call that works; with none set, it fails and the plain call follows.
    $r = Invoke-Adb $Serial @('shell', 'locksettings', 'set-pin', '--old', $Pin, $Pin)
    $first = $r
    if ($r.Code -ne 0) { $r = Invoke-Adb $Serial @('shell', 'locksettings', 'set-pin', $Pin) }
    if ($r.Code -eq 0) { Write-Output "qa/lock: screen-lock PIN set to $Pin on $Serial"; exit 0 }
    Write-Output "qa/lock: set-pin failed on $Serial (adb exit $($r.Code)): $("$($r.Out)".Trim()); the first try said: $("$($first.Out)".Trim())"
    exit 1
}
$r = Invoke-Adb $Serial @('shell', 'locksettings', 'clear', '--old', $Pin)
if ($r.Code -eq 0) { Write-Output "qa/lock: screen-lock PIN cleared on $Serial"; exit 0 }
if ("$($r.Out)" -match '(?i)no (password|credential|pin|lock)|not set|has no') { Write-Output "qa/lock: $Serial had no screen-lock PIN; nothing to clear"; exit 0 }
Write-Output "qa/lock: clear failed on $Serial (adb exit $($r.Code)): $("$($r.Out)".Trim())"
exit 1
