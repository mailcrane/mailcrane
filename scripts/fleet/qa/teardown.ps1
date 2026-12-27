<#
.SYNOPSIS
Ends a QA session: stops the emulator, stops Gradle if asked, reports free memory (#722).

.DESCRIPTION
    scripts/fleet/qa/teardown.ps1 [-Serial <adb serial>] [-Gradle] [-Keep]

After the emulator check, `adb emu kill` for a local emulator (emulator-NNNN); a remote one (a tunnel's
127.0.0.1:PORT) is powered off with `adb shell reboot -p` and disconnected, as qa-batch.ps1 does, because
`emu kill` needs the console port. Stopping the VM and closing the tunnel stay QA's job (docs/fleet.md, rule
12). -Gradle also runs `gradlew --stop` from the repository's android/ folder (for a Gradle run QA started
itself; heavy.ps1 stops its own; QA_GRADLEW swaps the wrapper for a fake in the tests). Run from the trusted
copy, which isn't a git checkout, it finds the repository from the current folder instead; that is a branch the
seat may not have written, so the stop is skipped there with a note unless QA_GRADLEW names the wrapper (#2621). -Keep leaves the
emulator up (only a person debugging). It prints the free memory in MB.

When the device is offline or gone (a memory kill, a dropped tunnel), only the emulator step is skipped: the
Gradle stop and the memory report still run, and the exit is 1. A reachable device that isn't an emulator is
refused (exit 2) before anything runs. Each adb and Gradle result is checked: a step that failed is named and
the exit is 1. Exits 0 when every step worked.

When navmode.ps1 left a saved original navigation mode for this serial (navmode-was-<serial>.txt in the QA
artifact folder, #3070), a reachable device gets `navmode.ps1 -Mode restore` first, -Keep or not. That is best
effort: a failed restore is a warning and doesn't change the exit code.
#>
param([string] $Serial, [switch] $Gradle, [switch] $Keep, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/teardown'
. (Join-Path $PSScriptRoot 'common.ps1')
$Serial = Resolve-QaDevice $Serial $Config -AllowOffline
$failed = @()
# navmode.ps1's saved original (#3070): best effort, a failure is only a warning. Found without Get-QaArtifactRoot,
# which would stop teardown (exit 2) outside a checkout.
$navDir = $env:QA_NAVMODE_STATE_DIR
if (-not $navDir) { $navCommon = Get-QaRepoPath '--git-common-dir'; if ($navCommon) { $navDir = Join-Path (Split-Path $navCommon.Path -Parent) '.worktrees/qa-artifacts' } }
if ($navDir -and (Test-Path -LiteralPath (Join-Path $navDir ('navmode-was-' + ($Serial -replace '[^A-Za-z0-9._-]', '_') + '.txt')))) {
    if ($QaOffline) { Write-Output "qa/teardown: warning: a navigation mode saved by navmode.ps1 was not restored ($Serial is offline); run navmode.ps1 -Mode restore when it is back" }
    else {
        $navArgs = @{ Mode = 'restore'; Serial = $Serial }
        if ($Config) { $navArgs.Config = $Config }
        $navOut = $null
        try { $navOut = & (Join-Path $PSScriptRoot 'navmode.ps1') @navArgs 2>&1; $navCode = $LASTEXITCODE } catch { $navOut = $_.Exception.Message; $navCode = 1 }
        foreach ($line in @($navOut)) { if ("$line".Trim()) { Write-Output "$line" } }
        if ($navCode -ne 0) { Write-Output "qa/teardown: warning: the navigation mode was not restored (navmode.ps1 exit $navCode); check it with navmode.ps1 -Mode show" }
    }
}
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
    $branchWrapper = $false
    if (-not $wrapper) {
        $root = Get-QaRepoPath '--show-toplevel'
        if ($root) {
            $wrapper = Join-Path (Join-Path $root.Path 'android') 'gradlew.bat'
            # From the trusted copy the root is the current folder's checkout: on review and QA a branch they didn't
            # write, whose gradlew.bat (and the wrapper jar it starts) would run with no prompt (#2621). Whatever the
            # seat is called, that wrapper isn't run: QA_GRADLEW names one to stop.
            $branchWrapper = -not $root.FromScript
        }
    }
    if ($branchWrapper) {
        Write-Output "qa/teardown: -Gradle skipped: $wrapper is the checked-out branch's wrapper, which this seat doesn't run (#2621); QA starts no Gradle, and QA_GRADLEW names a wrapper to stop"
    }
    elseif ($wrapper -and (Test-Path -LiteralPath $wrapper)) {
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
