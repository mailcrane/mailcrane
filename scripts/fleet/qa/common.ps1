<#
.SYNOPSIS
What the QA helpers in this folder share (#722): the emulator-only device check and the foreground check.
Dot-sourced, never run.

.DESCRIPTION
The caller sets $QaName (its name, for messages) first. This file defines $adbExe and $ghExe (QA_ADB and
QA_GH swap them for fakes in the tests), Exit-Refused, Resolve-QaDevice and Assert-Foreground, and pulls in
the emulator guard of qa-batch.ps1 (emu-guard.ps1). Every helper calls Resolve-QaDevice before any other adb
call, and every adb call carries the serial it returned. The only package a helper names is $QaPackage.
#>
$ghExe = if ($env:QA_GH) { $env:QA_GH } else { 'gh' }
$QaPackage = 'app.mailcrane.debug'
$QaRepo = 'mailcrane/mailcrane'
function Exit-Refused([string] $Why) { [Console]::Out.WriteLine("${QaName}: refused: $Why"); exit 2 }
. (Join-Path $PSScriptRoot '..\emu-guard.ps1')
try { $adbExe = Find-AdbExe $env:QA_ADB } catch { Exit-Refused $_.Exception.Message }

# The target device, or the run stops (exit 2) before anything else touches it: the given -Serial, or the
# first enabled emulator of qa-emulators.json; it must be up, and ro.kernel.qemu or ro.boot.qemu must be 1.
# Never the serial's look: a remote emulator is 127.0.0.1:5557 (#575). With -AllowOffline (teardown only), a
# device that is offline or gone sets $QaOffline and returns the serial, so the steps that need no device
# still run; a reachable device that isn't an emulator is still refused.
$QaOffline = $false
function Resolve-QaDevice([string] $Serial, [string] $Config, [switch] $AllowOffline) {
    if (-not $Serial) {
        $cfg = if ($Config) { $Config } else { Join-Path $PSScriptRoot '..\qa-emulators.json' }
        try { $emus = @(Read-EmulatorConfig $cfg) } catch { Exit-Refused "cannot read $cfg ($($_.Exception.Message))" }
        if ($emus.Count -eq 0) { Exit-Refused "no enabled emulator in $cfg." }
        $Serial = Get-Serial $emus[0]
    }
    if ($Serial -notmatch '^[A-Za-z0-9][A-Za-z0-9.:_-]*$') { Exit-Refused 'odd serial.' }
    if (-not (Test-DeviceState $Serial)) {
        if ($AllowOffline) { $script:QaOffline = $true; return $Serial }
        Exit-Refused "$Serial is offline or not connected."
    }
    if (-not (Test-IsEmulator $Serial)) { Exit-Refused "$Serial is not an emulator (ro.kernel.qemu / ro.boot.qemu isn't 1). Nothing was done." }
    return $Serial
}

# A gh call's output lines, or $null when gh failed (install-pr.ps1 and install-main.ps1).
function Invoke-GhLines([string[]] $GhArgs) {
    $r = Invoke-Native $ghExe $GhArgs
    if ($r.Code -ne 0) { return $null }
    return @($r.Out -split "`n")
}

# gh run list's rows, newest first by createdAt (ties: the larger databaseId), so a list that comes back out of order
# never makes the walk start at an old run (#3212). A row whose createdAt is missing or can't be read is dropped,
# as a bad sha is.
function Sort-QaRuns($Runs) {
    $keyed = foreach ($run in @($Runs)) {
        $t = [datetime]::MinValue
        $v = $run.createdAt
        if ($v -is [datetime]) { $t = $v.ToUniversalTime() }
        elseif (-not [datetime]::TryParse("$v", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal, [ref]$t)) { continue }
        $id = 0L
        if (-not [long]::TryParse("$($run.databaseId)", [ref]$id)) { continue }
        [pscustomobject]@{ Run = $run; Time = $t; Id = $id }
    }
    if (@($Runs).Count -gt 0 -and @($keyed).Count -eq 0) { Exit-Refused "none of gh run list's rows has a readable createdAt and databaseId." }
    return @($keyed | Sort-Object -Property @{ Expression = { $_.Time }; Descending = $true }, @{ Expression = { $_.Id }; Descending = $true } | ForEach-Object { $_.Run })
}

# Whether the debug app has the focus: dumpsys window's mCurrentFocus names app.mailcrane.debug.
function Test-Foreground([string] $Serial) {
    $r = Invoke-Adb $Serial @('shell', 'dumpsys', 'window')
    if ($r.Code -ne 0) { return $false }
    $focus = @($r.Out -split "`n" | Where-Object { $_ -match 'mCurrentFocus=' }) | Select-Object -First 1
    return ("$focus" -match "[ /{]$([regex]::Escape($QaPackage))[/}]")
}

# A `git rev-parse --path-format=absolute $What` answer for the QA helpers: from this script's checkout, as before;
# or, from the trusted copy (#2621: its .trusted-copy marker, so a trusted folder that happens to sit inside some
# other repository still counts) or a folder outside any repository, from the current folder's checkout, the seat's
# own. $null when there is none. FromScript says which one answered.
function Get-QaRepoPath([string] $What) {
    $here = (Get-Location -PSProvider FileSystem).ProviderPath
    $fromTrusted = Test-Path -LiteralPath (Join-Path $PSScriptRoot '..\.trusted-copy')
    $sources = if ($fromTrusted) { @($here) } else { @($PSScriptRoot, $here) }
    foreach ($from in $sources) {
        $g = Invoke-Native 'git' @('-C', $from, 'rev-parse', '--path-format=absolute', $What)
        $path = "$($g.Out)".Trim()
        if ($g.Code -eq 0 -and $path) { return [pscustomobject]@{ Path = $path; FromScript = (-not $fromTrusted -and $from -eq $PSScriptRoot) } }
    }
    return $null
}

# The repository's .worktrees/qa-artifacts folder, from any worktree: found from this script's checkout, not
# from the shell's current folder; from the trusted copy, from the current folder's checkout (Get-QaRepoPath).
function Get-QaArtifactRoot {
    $common = Get-QaRepoPath '--git-common-dir'
    if (-not $common) { Exit-Refused 'not inside the repository: pass -OutDir.' }
    return (Join-Path (Split-Path $common.Path -Parent) '.worktrees/qa-artifacts')
}
