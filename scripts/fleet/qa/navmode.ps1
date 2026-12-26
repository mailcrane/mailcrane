<#
.SYNOPSIS
Switches the emulator between 3-button and gesture navigation and puts the original back, for QA's navigation-mode cases (#3070).

.DESCRIPTION
    scripts/fleet/qa/navmode.ps1 -Mode threebutton|gesture|show|restore [-Serial <adb serial>] [-Config <emulators.json>]

Raw `adb` is refused for QA by design; this is the trusted way to change the system navigation mode. The device is
chosen and checked as in share.ps1 (common.ps1): a phone is refused (exit 2) before any `cmd` or `settings` call.

-Mode threebutton or gesture: reads the current mode (`settings get secure navigation_mode`: 0 three-button,
2 gestural), saves it in navmode-was-<serial>.txt under the QA artifact folder (.worktrees/qa-artifacts; one file per
emulator, the serial's characters other than `A-Za-z0-9._-` as `_`) BEFORE the change,
and only when no valid saved original is there: a second call never overwrites it, so restore goes back to the real
original (it says it is keeping it). Then `cmd overlay enable-exclusive --category <overlay>` with one of two fixed
overlay names, com.android.internal.systemui.navbar.threebutton or com.android.internal.systemui.navbar.gestural
(enable-exclusive turns the other navigation overlays of the category off). It reads the mode back, polling up to
10 times QA_SETTLE_MS apart (default 500), and exits 1 when the overlay call fails or the mode never shows.
-Mode show: prints the current mode (threebutton, gesture, twobutton or unknown) and changes nothing.
-Mode restore: sets the saved original back, reads it back, then deletes that serial's file; exit 1 when nothing is
saved or the read-back fails (the file is kept then). teardown.ps1 and emu.ps1 shutdown run it too when the file
exists, and emu.ps1 restore warns while it is there.

The mode lasts until restored, also across a reboot of the VM: always restore, and check with show. The saved
file is read only as exactly `threebutton` or `gesture`; anything else counts as absent. An original that isn't one
of the two (two-button, or unreadable) is not saved, with a warning: restore can't go back to it.
-Mode is matched exactly (lower case, one of the four words); anything else, an overlay name included, is refused
with exit 2 before any adb call, and never reaches `cmd overlay`.

Not yet checked on the API 34 image (no emulator run was available to the author): whether enable-exclusive is the
call that switches the mode there; if it isn't, the read-back fails and the exit is 1, never a silent success.
QA_ADB swaps adb for a fake and QA_NAVMODE_STATE_DIR the folder of the saved files in the tests.
Exit 0: done and read back. Exit 1: failed, not confirmed, or nothing to restore. Exit 2: refused.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Mode,
    [string] $Serial,
    [string] $Config,
    [Parameter(ValueFromRemainingArguments = $true)] [string[]] $Rest
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/navmode'
. (Join-Path $PSScriptRoot 'common.ps1')

$overlays = @{
    threebutton = 'com.android.internal.systemui.navbar.threebutton'
    gesture     = 'com.android.internal.systemui.navbar.gestural'
}
if (@($Rest | Where-Object { $null -ne $_ }).Count) { Exit-Refused "unknown argument '$(($Rest -join ' ') -replace '[^\x20-\x7e]', '?')'. Nothing was done." }
if ($Mode -cnotmatch '\A(threebutton|gesture|show|restore)\z') { Exit-Refused "-Mode needs one of threebutton, gesture, show, restore; got '$($Mode -replace '[^\x20-\x7e]', '?')'." }

$stateDir = if ($env:QA_NAVMODE_STATE_DIR) { $env:QA_NAVMODE_STATE_DIR } else { Get-QaArtifactRoot }
$settleMs = if ($env:QA_SETTLE_MS -match '^\d+$') { [int]$env:QA_SETTLE_MS } else { 500 }

$Serial = Resolve-QaDevice $Serial $Config
# One saved original per emulator, as language.ps1 keeps one per serial: another emulator's never applies here.
$stateFile = Join-Path $stateDir ('navmode-was-' + ($Serial -replace '[^A-Za-z0-9._-]', '_') + '.txt')

# The current mode: threebutton, gesture, twobutton, or $null when it can't be read.
function Get-NavMode {
    $r = Invoke-Adb $Serial @('shell', 'settings', 'get', 'secure', 'navigation_mode')
    if ($r.Code -ne 0) { return $null }
    $v = @("$($r.Out)" -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '\A\d+\z' }) | Select-Object -Last 1
    switch ("$v") { '0' { return 'threebutton' } '1' { return 'twobutton' } '2' { return 'gesture' } default { return $null } }
}
# The saved original, or $null when there is none or it isn't one of the two valid words.
function Get-Saved {
    if (-not (Test-Path -LiteralPath $stateFile)) { return $null }
    $v = ("$(Get-Content -LiteralPath $stateFile -Raw -ErrorAction SilentlyContinue)").Trim()
    if ($v -cmatch '\A(threebutton|gesture)\z') { return $v }
    return $null
}
# Turns on the overlay for $Want and polls the read-back; $true when the mode shows $Want.
function Set-NavMode([string] $Want) {
    $r = Invoke-Adb $Serial @('shell', 'cmd', 'overlay', 'enable-exclusive', '--category', $overlays[$Want]) -KeepErr
    $script:lastSet = $r
    if ($r.Code -ne 0) { return $false }
    for ($i = 0; $i -lt 10; $i++) {
        if ((Get-NavMode) -ceq $Want) { return $true }
        if ($settleMs -gt 0) { Start-Sleep -Milliseconds $settleMs }
    }
    return $false
}
function Get-Said { "enable-exclusive said (exit $($script:lastSet.Code)): $("$($script:lastSet.Out)".Trim()); the mode now reads $(Get-NavMode)" }

if ($Mode -ceq 'show') {
    $now = Get-NavMode
    if ($null -eq $now) { Write-Output "qa/navmode: the navigation mode could not be read on $Serial"; exit 1 }
    $saved = Get-Saved
    Write-Output $now
    Write-Output "qa/navmode: $Serial is in $now navigation$(if ($saved) { "; the original saved for restore is $saved" })"
    exit 0
}

if ($Mode -ceq 'restore') {
    $saved = Get-Saved
    if (-not $saved) {
        $why = if (Test-Path -LiteralPath $stateFile) { Remove-Item -LiteralPath $stateFile -Force; ' (the saved file held no valid mode and was removed)' } else { '' }
        Write-Output "qa/navmode: nothing to restore on $Serial$why; set the mode by hand if it is wrong."
        exit 1
    }
    if (Set-NavMode $saved) {
        Remove-Item -LiteralPath $stateFile -Force
        Write-Output "qa/navmode: restored $saved navigation on $Serial, read back"
        exit 0
    }
    Write-Output "qa/navmode: $saved navigation did not come back on $Serial. $(Get-Said). The saved original stays in $stateFile."
    exit 1
}

# threebutton or gesture: save the original first (never over a valid saved one), then switch.
$prev = Get-NavMode
$saved = Get-Saved
if ($saved) { Write-Output "qa/navmode: keeping the original saved by an earlier call ($saved); restore goes back to it." }
elseif ($prev -ceq 'threebutton' -or $prev -ceq 'gesture') {
    New-Item -ItemType Directory -Force $stateDir | Out-Null
    [IO.File]::WriteAllText($stateFile, $prev, (New-Object Text.UTF8Encoding $false))
    Write-Output "qa/navmode: previous mode on ${Serial}: $prev (saved for restore)"
}
else { Write-Output "qa/navmode: warning: the current mode on $Serial is $(if ($prev) { $prev } else { 'unreadable' }); it is not saved, so restore can't go back to it." }
if (Set-NavMode $Mode) { Write-Output "qa/navmode: $Mode navigation set on $Serial, read back"; exit 0 }
Write-Output "qa/navmode: the mode did not become $Mode on $Serial. $(Get-Said)."
exit 1
