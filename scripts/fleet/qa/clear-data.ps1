<#
.SYNOPSIS
Clears the debug app's data on the emulator (`pm clear`), so QA gets back to a clean app, for example after the app
lock left the emulator stuck on its lock screen (#3062).

.DESCRIPTION
    scripts/fleet/qa/clear-data.ps1 [-Serial <adb serial>] [-Config <emulators.json>]

After the emulator check (common.ps1: a reachable device that isn't an emulator is refused with exit 2 before any
other adb call, as in teardown.ps1), runs `adb -s <serial> shell pm clear app.mailcrane.debug`. The package is
fixed ($QaPackage, the debug app) and no parameter names another, so the release app is never touched. A remote
emulator over a tunnel (127.0.0.1:PORT) is allowed, as in the other qa/ helpers.

This is on purpose the one way QA clears app data without a prompt: raw `adb shell pm` stays denied on the seats,
and QA's allow lines name only the trusted copy of this script (seat-permissions.json), whose package and emulator
check a branch can't change. The lead's spec on #3062 decided that.

`pm clear` prints `Success` or `Failed` and adb shell may exit 0 either way, so its output is read: exit 0 only when
adb exited 0 and printed a line that is exactly `Success`. Then it prints one line: the data was cleared, and the
account must be added again from the first-run screen (qa/account.ps1).

Exit 0: cleared. Exit 1: the device is offline or not connected (nothing was run on it), or `pm clear` did not
say Success (`Failed` most often means the debug app isn't installed; the output is shown). Exit 2: refused (not
an emulator, an odd serial, no emulator in the config).
#>
[CmdletBinding(PositionalBinding = $false)]
param([string] $Serial, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/clear-data'
. (Join-Path $PSScriptRoot 'common.ps1')
# -AllowOffline: an offline or missing device is exit 1 here, not a refusal; a phone is still refused (exit 2).
$Serial = Resolve-QaDevice $Serial $Config -AllowOffline
if ($QaOffline) {
    [Console]::Out.WriteLine("${QaName}: $Serial is offline or not connected: nothing cleared. Start the emulator (or its tunnel) and run it again.")
    exit 1
}
$r = Invoke-Adb $Serial @('shell', 'pm', 'clear', $QaPackage) -KeepErr
$lines = @("$($r.Out)" -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$said = ($lines -join ' | ')
if ($said.Length -gt 400) { $said = $said.Substring(0, 400) + '...' }
if ($r.Code -eq 0 -and ($lines -ccontains 'Success')) {
    [Console]::Out.WriteLine("${QaName}: $QaPackage data cleared on ${Serial}; the app starts at the first-run screen, so add the account again with qa/account.ps1, which grants POST_NOTIFICATIONS again (pm clear revoked it).")
    exit 0
}
if ($lines.Count -eq 0) {
    [Console]::Out.WriteLine("${QaName}: pm clear $QaPackage gave no answer on $Serial (adb exit $($r.Code)): nothing confirmed cleared.")
}
elseif ($lines -match '^Failed') {
    [Console]::Out.WriteLine("${QaName}: pm clear $QaPackage failed on ${Serial}: is the debug app installed? (qa/install-main.ps1 or qa/install-pr.ps1) pm said: $said")
}
else {
    [Console]::Out.WriteLine("${QaName}: pm clear $QaPackage did not say Success on $Serial (adb exit $($r.Code)): $said")
}
exit 1
