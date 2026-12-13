<#
.SYNOPSIS
Picks the QA target device and refuses anything that isn't an emulator (#722).

.DESCRIPTION
    scripts/fleet/qa/device.ps1 [-Serial <adb serial>] [-Config <emulators.json>]

A device counts as an emulator only if `getprop ro.kernel.qemu` or `getprop ro.boot.qemu` returns 1
(docs/fleet.md, "The maintainer's phone"), never by its serial: a remote emulator is 127.0.0.1:5557 (#575).
Without -Serial it takes the first enabled emulator of scripts/fleet/qa-emulators.json. It prints the serial
and exits 0, or says why and exits 2 having done nothing to the device. Every other helper here runs the same
check first (common.ps1).
#>
param([string] $Serial, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/device'
. (Join-Path $PSScriptRoot 'common.ps1')
Write-Output (Resolve-QaDevice $Serial $Config)
exit 0
