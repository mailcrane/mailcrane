<#
.SYNOPSIS
Sets or clears the emulator's screen-lock PIN, for QA recipes that need a locked screen (#2819).

.DESCRIPTION
    scripts/fleet/qa/lock.ps1 -Set   [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/lock.ps1 -Clear [-Serial <adb serial>] [-Config <emulators.json>]

After the emulator check (common.ps1: a phone is refused with exit 2 before any other call), -Set runs
`adb shell locksettings set-pin --old 1234 1234`, then `set-pin 1234` if verify doesn't confirm the PIN (an exit code isn't trusted), and -Clear runs `adb shell locksettings clear --old 1234`. The PIN is
fixed at 1234 and is not a parameter: it protects nothing, it is a test state, and only an emulator is touched.
-Set tries `--old 1234` first (a device that already has the PIN), then the plain call (a device with none); the run
fails if the device has another PIN. -Clear on a device with no PIN is not an error (exit 0, it says so).
Exactly one of -Set and -Clear.

Check after the call (#3041): `locksettings set-pin` and `clear` can exit 0 and change nothing, so each is followed by
`adb shell locksettings verify --old 1234`, and its OUTPUT is read, not only its exit code (some Android versions
exit 0 on a mismatch). -Set prints "PIN set" only when verify says the credential was verified; otherwise it exits 1
with the set-pin and verify output. -Clear exits 1 (with verify's output) when verify still accepts 1234; a verify that
fails or says nothing is the expected state after a clear (no credential), so it is not an error there.
Wording (AOSP LockSettingsShellCommand.runVerify, no emulator run was available): success prints
"Lock credential verified successfully", a mismatch prints "Old password '<pin>' didn't match". The match is loose
and case-insensitive, anywhere in the output (adb warnings and CR/LF may surround it), and a failure phrase wins. Exit 0: the state asked for is in place. Exit 1: the lock command failed or the check did not confirm it.
Exit 2: refused (not an emulator, offline, both or neither switch).
#>
param([switch] $Set, [switch] $Clear, [string] $Serial, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/lock'
. (Join-Path $PSScriptRoot 'common.ps1')
if ($Set -eq $Clear) { Exit-Refused 'give exactly one of -Set and -Clear.' }
$Serial = Resolve-QaDevice $Serial $Config
$Pin = '1234'
# Does `locksettings verify --old 1234` say the PIN is in place? True only on exit 0 with the success phrase and no failure phrase.
# AOSP's runVerify (LockSettingsShellCommand.java) prints "Lock credential verified successfully" or "Old password '...' didn't match"; match loosely.
function Test-PinVerified($r) {
    $t = "$($r.Out)"
    if ($r.Code -ne 0) { return $false }
    # Only a mismatch phrase vetoes the success line; an adb warning with "error" or "fail" in it does not.
    if ($t -match "(?i)didn'?t match|did not match|doesn'?t match|not verified|incorrect") { return $false }
    return ($t -match '(?i)verified|success')
}
# Did verify not run at all (adb or the device failed), rather than run and reject the PIN?
function Test-VerifyBroken($r) { return ($r.Code -ne 0 -and "$($r.Out)" -match '(?i)error: |offline|no devices|unauthorized|device .*not found|closed') }
function Get-Verify { Invoke-Adb $Serial @('shell', 'locksettings', 'verify', '--old', $Pin) }
if ($Set) {
    # Decide by the verify read-back, never by an exit code: `set-pin --old 1234 1234` on a device with no PIN can print an error
    # and still exit 0 (seen on the emulator: Settings showed "None"). So: the --old call, verify; if the PIN isn't there, the
    # plain call (a device with none), verify again.
    $first = Invoke-Adb $Serial @('shell', 'locksettings', 'set-pin', '--old', $Pin, $Pin)
    $v = Get-Verify
    if (Test-PinVerified $v) { Write-Output "qa/lock: screen-lock PIN set to $Pin on $Serial (verified)"; exit 0 }
    if (Test-VerifyBroken $v) { Write-Output "qa/lock: verify could not run on $Serial (adb exit $($v.Code)): $("$($v.Out)".Trim()); the PIN state is unknown. set-pin said: $("$($first.Out)".Trim())"; exit 1 }
    $r = Invoke-Adb $Serial @('shell', 'locksettings', 'set-pin', $Pin)
    if ($r.Code -ne 0) {
        Write-Output "qa/lock: set-pin failed on $Serial (adb exit $($r.Code)): $("$($r.Out)".Trim()); the first try said: $("$($first.Out)".Trim())"
        exit 1
    }
    $v = Get-Verify
    if (Test-PinVerified $v) { Write-Output "qa/lock: screen-lock PIN set to $Pin on $Serial (verified)"; exit 0 }
    Write-Output "qa/lock: set-pin exited 0 on $Serial but the PIN is not in place (verify exit $($v.Code)). set-pin said: $("$($r.Out)".Trim()); the first try said: $("$($first.Out)".Trim()); verify said: $("$($v.Out)".Trim())"
    exit 1
}
$r = Invoke-Adb $Serial @('shell', 'locksettings', 'clear', '--old', $Pin)
$had = $true
if ($r.Code -ne 0) {
    if ("$($r.Out)" -match '(?i)no (password|credential|pin|lock)|not set|has no') { $had = $false }
    else {
        Write-Output "qa/lock: clear failed on $Serial (adb exit $($r.Code)): $("$($r.Out)".Trim())"
        exit 1
    }
}
$v = Get-Verify
if (Test-VerifyBroken $v) { Write-Output "qa/lock: verify could not run on $Serial (adb exit $($v.Code)): $("$($v.Out)".Trim()); clear said: $("$($r.Out)".Trim()); the PIN state is unknown."; exit 1 }
if (Test-PinVerified $v) {
    Write-Output "qa/lock: clear exited $($r.Code) on $Serial but the PIN still verifies. clear said: $("$($r.Out)".Trim()); verify said: $("$($v.Out)".Trim())"
    exit 1
}
if ($had) { Write-Output "qa/lock: screen-lock PIN cleared on $Serial (verify no longer accepts it)" } else { Write-Output "qa/lock: $Serial had no screen-lock PIN; nothing to clear" }
exit 0
