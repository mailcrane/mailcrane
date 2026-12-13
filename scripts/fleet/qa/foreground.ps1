<#
.SYNOPSIS
Asserts that the debug app is in the foreground, so no tap or text goes to another app (#722).

.DESCRIPTION
    scripts/fleet/qa/foreground.ps1 [-Serial <adb serial>] [-Config <emulators.json>]

After the emulator check, reads `dumpsys window` and looks for app.mailcrane.debug in mCurrentFocus. Exits 0
when it has the focus, 1 when something else does (it prints what), 2 when the device isn't an emulator.
#>
param([string] $Serial, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/foreground'
. (Join-Path $PSScriptRoot 'common.ps1')
$Serial = Resolve-QaDevice $Serial $Config
if (Test-Foreground $Serial) { Write-Output "qa/foreground: $QaPackage has the focus on $Serial"; exit 0 }
Write-Output "qa/foreground: $QaPackage is not in the foreground on $Serial; do not send input"
exit 1
