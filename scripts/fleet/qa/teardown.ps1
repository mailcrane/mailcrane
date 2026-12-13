<#
.SYNOPSIS
Ends a QA session: stops the emulator, stops Gradle if asked, reports free memory (#722).

.DESCRIPTION
    scripts/fleet/qa/teardown.ps1 [-Serial <adb serial>] [-Gradle] [-Keep]

After the emulator check, `adb emu kill` for a local emulator (emulator-NNNN); a remote one (a tunnel's
127.0.0.1:PORT) is powered off with `adb shell reboot -p` and disconnected, as qa-batch.ps1 does, because
`emu kill` needs the console port. Stopping the VM and closing the tunnel stay QA's job (docs/fleet.md, rule
12). -Gradle also runs `gradlew --stop` from the repository's android/ folder (for a Gradle run QA started
itself; heavy.ps1 stops its own; QA_GRADLEW swaps the wrapper for a fake in the tests). -Keep leaves the
emulator up (only a person debugging). It prints the free memory in MB.

When the device is offline or gone (a memory kill, a dropped tunnel), only the emulator step is skipped: the
Gradle stop and the memory report still run, and the exit is 1. A reachable device that isn't an emulator is
refused (exit 2) before anything runs. Each adb and Gradle result is checked: a step that failed is named and
the exit is 1. Exits 0 when every step worked.
#>
param([string] $Serial, [switch] $Gradle, [switch] $Keep, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/teardown'
. (Join-Path $PSScriptRoot 'common.ps1')
$Serial = Resolve-QaDevice $Serial $Config -AllowOffline
$failed = @()
if ($QaOffline) {
    Write-Output "qa/teardown: $Serial is offline or not connected: emulator step skipped"
    $failed += 'emulator (offline)'
    # A remote serial left in adb's list as offline would confuse the next session's connect.
    if ($Serial -notmatch '^emulator-\d+$') {
        $d = Invoke-Native $adbExe @('disconnect', $Serial)
        if ($d.Code -eq 0) { Write-Output "qa/teardown: $Serial disconnected; stop the VM and the tunnel yourself" }
        else { Write-Output "qa/teardown: adb disconnect $Serial failed (exit $($d.Code))"; $failed += 'disconnect' }
    }
}
elseif ($Keep) { Write-Output "qa/teardown: -Keep: $Serial left up" }
elseif ($Serial -match '^emulator-\d+$') {
    $k = Invoke-Adb $Serial @('emu', 'kill')
    if ($k.Code -eq 0) { Write-Output "qa/teardown: emu kill sent to $Serial" }
    else { Write-Output "qa/teardown: emu kill failed on $Serial (adb exit $($k.Code)); it may still be running"; $failed += 'emu kill' }
}
else {
    $p = Invoke-Adb $Serial @('shell', 'reboot', '-p')
    $d = Invoke-Native $adbExe @('disconnect', $Serial)
    if ($p.Code -eq 0) { Write-Output "qa/teardown: $Serial powered off" }
    else { Write-Output "qa/teardown: reboot -p failed on $Serial (adb exit $($p.Code)); it may still be running"; $failed += 'reboot -p' }
    if ($d.Code -eq 0) { Write-Output "qa/teardown: $Serial disconnected; stop the VM and the tunnel yourself" }
    else { Write-Output "qa/teardown: adb disconnect $Serial failed (exit $($d.Code)); stop the VM and the tunnel yourself"; $failed += 'disconnect' }
}
if ($Gradle) {
    $wrapper = $env:QA_GRADLEW
    if (-not $wrapper) {
        $g = Invoke-Native 'git' @('-C', $PSScriptRoot, 'rev-parse', '--path-format=absolute', '--show-toplevel')
        if ($g.Code -eq 0 -and $g.Out) { $wrapper = Join-Path (Join-Path $g.Out.Trim() 'android') 'gradlew.bat' }
    }
    if ($wrapper -and (Test-Path -LiteralPath $wrapper)) {
        $s = Invoke-Native $wrapper @('--stop')
        if ($s.Code -eq 0) { Write-Output 'qa/teardown: gradlew --stop done' }
        else { Write-Output "qa/teardown: gradlew --stop failed (exit $($s.Code))"; $failed += 'gradlew --stop' }
    }
    else { Write-Output 'qa/teardown: no gradlew.bat found, Gradle not stopped'; $failed += 'gradlew --stop (no wrapper)' }
}
$free = $null
try { $free = [int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1024) } catch { }
if ($null -ne $free) { Write-Output "qa/teardown: $free MB of memory free" } else { Write-Output 'qa/teardown: free memory could not be read' }
if ($failed.Count -gt 0) { Write-Output "qa/teardown: not done: $($failed -join ', ')"; exit 1 }
exit 0
