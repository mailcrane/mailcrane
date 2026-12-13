<#
.SYNOPSIS
The emulator guard that qa-batch.ps1 and emu.ps1 share (#1950): native calls, adb on one serial, the device
state, the config reader and its validation, and the qemu check. Dot-sourced, never run.

.DESCRIPTION
The caller defines $adbExe (the adb to run) and Exit-Refused (prints why and exits 1) before calling these.
#>

# The adb to run (#2211): the override when one is given (the tests' fake), else `adb` when PATH has it, else
# platform-tools of ANDROID_HOME, then ANDROID_SDK_ROOT. Throws a message naming both variables when none has it.
function Find-AdbExe([string] $Override) {
    if ($Override) { return $Override }
    if (Get-Command 'adb' -CommandType Application -ErrorAction SilentlyContinue) { return 'adb' }
    foreach ($sdk in @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT)) {
        if (-not $sdk) { continue }
        foreach ($n in 'adb.exe', 'adb', 'adb.cmd') {
            $p = Join-Path (Join-Path $sdk 'platform-tools') $n
            if (Test-Path -LiteralPath $p -PathType Leaf) { return $p }
        }
    }
    throw 'adb is not on PATH, and neither ANDROID_HOME nor ANDROID_SDK_ROOT has platform-tools\adb. Install the platform-tools or set one of them.'
}

# Native tools (adb, gh, maestro): Windows PowerShell 5.1 turns any stderr line from a native call into a
# terminating error under 'Stop' (adb's "daemon not running", "device not found"), so they run under
# 'Continue' and are judged by exit code and stdout (#1170 review). -KeepErr merges stderr into the text.
function Invoke-Native([string] $Exe, [string[]] $NativeArgs, [switch] $KeepErr) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        if ($KeepErr) { $out = & $Exe @NativeArgs 2>&1 } else { $out = & $Exe @NativeArgs 2>$null }
        $code = $LASTEXITCODE
    }
    finally { $ErrorActionPreference = $old }
    $text = ((@($out) | ForEach-Object { "$_" }) -join "`n").Trim()
    return [pscustomobject]@{ Code = $code; Out = $text }
}
# No helper may be named after a tool (adb, gh, maestro, emulator): PowerShell runs a function before an
# application, so `& 'adb'` in Invoke-Native would call the helper again until CallDepthOverflow (#1288).
function Invoke-Adb([string] $Serial, [string[]] $AdbArgs, [switch] $KeepErr) {
    return (Invoke-Native $adbExe (@('-s', $Serial) + $AdbArgs) -KeepErr:$KeepErr)
}
# Whether `adb get-state` says the device is up: any line of its output that is exactly `device` (#1634).
# A stray line (a daemon or profile note) doesn't hide it; "offline", "unauthorized", "device offline"
# and no answer stay false.
function Test-DeviceState([string] $Serial) {
    $r = Invoke-Adb $Serial @('get-state')
    return (@($r.Out -split "`n" | Where-Object { $_.Trim() -eq 'device' }).Count -gt 0)
}
# The enabled entries of an emulator config: {name, port, host, local, avd, enabled, fallback}.
function Read-EmulatorConfig([string] $Path) {
    if (-not (Test-Path -LiteralPath $Path)) { Exit-Refused "no emulator config at $Path." }
    $cfg = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    # Without an emulators array, Windows PowerShell pipes one $null through: dropped, so the list is empty.
    return @($cfg.emulators | Where-Object { $null -ne $_ -and $_.enabled -ne $false })
}
# A port from 1024 to 65535, an even console port for a local one, a plain host name: or the run stops.
function Assert-EmulatorEntry($Emus) {
    foreach ($e in $Emus) {
    if (-not ($e.port -is [int] -or $e.port -is [long]) -or $e.port -lt 1024 -or $e.port -gt 65535) {
        Exit-Refused "emulator '$($e.name)' needs a port from 1024 to 65535."
    }
    if ($e.local -eq $true -and $e.port % 2 -ne 0) { Exit-Refused "local emulator '$($e.name)' needs an even console port." }
    if ($e.host -and $e.host -notmatch '^[A-Za-z0-9.-]+$') { Exit-Refused "emulator '$($e.name)' has an odd host." }
}
}
function Get-Serial($e) {
    if ($e.local -eq $true) { return "emulator-$($e.port)" }
    $h = if ($e.host) { $e.host } else { '127.0.0.1' }
    return "${h}:$($e.port)"
}
# ro.kernel.qemu or ro.boot.qemu is 1 (Invoke-Native trims CR, LF and spaces). Never the serial: a remote
# emulator doesn't look like one (#575).
function Test-IsEmulator([string] $Serial) {
    $a = (Invoke-Adb $Serial @('shell', 'getprop', 'ro.kernel.qemu')).Out
    $b = (Invoke-Adb $Serial @('shell', 'getprop', 'ro.boot.qemu')).Out
    return ($a -eq '1' -or $b -eq '1')
}
