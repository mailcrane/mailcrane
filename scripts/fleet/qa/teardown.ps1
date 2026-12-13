<#
.SYNOPSIS
Ends a QA session: stops the emulator, stops Gradle if asked, reports free memory (#722).

.DESCRIPTION
    scripts/fleet/qa/teardown.ps1 [-Serial <adb serial>] [-Gradle] [-Keep]

After the emulator check, `adb emu kill` for a local emulator (emulator-NNNN); a remote one (a tunnel's
127.0.0.1:PORT) is powered off with `adb shell reboot -p` and disconnected, as qa-batch.ps1 does, because
`emu kill` needs the console port. Stopping the VM and closing the tunnel stay QA's job (docs/fleet.md, rule
12). -Gradle also runs `gradlew --stop` from the repository's android/ folder (for a Gradle run QA started
itself; heavy.ps1 stops its own). -Keep leaves the emulator up (only a person debugging). It prints the free
memory in MB.
#>
param([string] $Serial, [switch] $Gradle, [switch] $Keep, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/teardown'
. (Join-Path $PSScriptRoot 'common.ps1')
$Serial = Resolve-QaDevice $Serial $Config
if ($Keep) { Write-Output "qa/teardown: -Keep: $Serial left up" }
elseif ($Serial -match '^emulator-\d+$') {
    Invoke-Adb $Serial @('emu', 'kill') | Out-Null
    Write-Output "qa/teardown: emu kill sent to $Serial"
}
else {
    Invoke-Adb $Serial @('shell', 'reboot', '-p') | Out-Null
    Invoke-Native $adbExe @('disconnect', $Serial) | Out-Null
    Write-Output "qa/teardown: $Serial powered off and disconnected; stop the VM and the tunnel yourself"
}
if ($Gradle) {
    $g = Invoke-Native 'git' @('-C', $PSScriptRoot, 'rev-parse', '--path-format=absolute', '--show-toplevel')
    $wrapper = Join-Path (Join-Path $g.Out.Trim() 'android') 'gradlew.bat'
    if ($g.Code -eq 0 -and (Test-Path -LiteralPath $wrapper)) {
        Invoke-Native $wrapper @('--stop') | Out-Null
        Write-Output 'qa/teardown: gradlew --stop done'
    }
    else { Write-Output 'qa/teardown: no gradlew.bat found, Gradle not stopped' }
}
$free = $null
try { $free = [int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1024) } catch { }
if ($null -ne $free) { Write-Output "qa/teardown: $free MB of memory free" } else { Write-Output 'qa/teardown: free memory could not be read' }
exit 0
